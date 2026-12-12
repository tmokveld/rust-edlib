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
        return Ok(find_exact(query, target)?.map(|_| 0));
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
    let score = budget.doubling(m - 1, |k| {
        kernel::semiglobal(profile, target.iter().copied(), k, true, &mut blocks)
    });
    Ok(score.or(empty))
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
/// Returns the start of a match, without a query profile or a list of ends.
pub(super) fn find_exact(query: &[u8], target: &[u8]) -> Result<Option<usize>, AlignError> {
    let m = query.len();
    debug_assert!(m > 0 && m <= target.len());
    if let [byte] = query {
        return Ok(target.iter().position(|b| b == byte));
    }
    let Some((head, tail)) = query.split_first_chunk::<8>() else {
        return Ok(target.windows(m).position(|window| window == query));
    };

    // Charge a full window for each failed verification. Once another one
    // would exceed a target-length budget, finish in linear time with KMP.
    let mut budget = target.len();
    for (start, window) in target.windows(m).enumerate() {
        if window.first_chunk::<8>() != Some(head) {
            continue;
        }
        if &window[8..] == tail {
            return Ok(Some(start));
        }
        budget -= m;
        if budget < m {
            // Only starts through `start` were ruled out, not overlapping windows.
            let next = start + 1;
            return Ok(kmp(query, &target[next..])?.map(|offset| next + offset));
        }
    }
    Ok(None)
}

fn kmp(query: &[u8], target: &[u8]) -> Result<Option<usize>, AlignError> {
    if target.len() < query.len() {
        return Ok(None);
    }
    // borders[n-1] is the longest proper prefix that is a suffix of query[..n].
    let advance = |mut n: usize, byte: u8, borders: &[usize]| {
        while n > 0 && query[n] != byte {
            n = borders[n - 1];
        }
        n + usize::from(query[n] == byte)
    };
    let mut borders = Vec::new();
    borders
        .try_reserve_exact(query.len())
        .map_err(|_| AlignError::InputTooLong)?;
    borders.push(0);
    let mut matched = 0;
    for &byte in &query[1..] {
        matched = advance(matched, byte, &borders);
        borders.push(matched);
    }

    matched = 0;
    for (i, &byte) in target.iter().enumerate() {
        matched = advance(matched, byte, &borders);
        if matched == query.len() {
            return Ok(Some(i + 1 - matched));
        }
    }
    Ok(None)
}
