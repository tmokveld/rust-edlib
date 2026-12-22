//! Unbanded global columns for a target whose eventual length is unknown.

use super::AlignError;
use crate::kernel::{ProfileLayout, Sequence, buffer};
use std::sync::Arc;

mod lanes;
mod packed;

// Test the length bound at block boundaries, not in the column loop.
const CHECKPOINT: usize = 64;

const BITS: usize = usize::BITS as usize;

/// Fixed queries for scoring a growing target by global Levenshtein distance.
///
/// The preparation owns the equality masks, not the input slices. Start any
/// number of independent targets with [`Self::start`], or clone a state to
/// share a target prefix. Bytes compare literally, including zero.
///
/// With `Q` queries and `W` machine words of query positions (rounded up
/// separately per query), each appended byte costs O(Q + W). The state uses
/// O(Q + W) space, independent of the target length. The masks use one row
/// of words per distinct query byte and one row for all other bytes.
///
/// ```
/// use rust_edlib::IncrementalGlobal;
///
/// let prepared = IncrementalGlobal::new(&[b"ACGT", b"ACCT", b"ACGTA"])?;
/// let mut state = prepared.start()?;
/// assert_eq!(state.distances(), &[4, 4, 5]);
/// state.extend(b"AC")?;
/// let mut other = state.clone();
/// state.push(b'G')?;
/// other.push(b'C')?;
/// assert_eq!(state.distances(), &[1, 2, 2]);
/// assert_eq!(other.distances(), &[2, 1, 3]);
/// # Ok::<(), rust_edlib::AlignError>(())
/// ```
pub struct IncrementalGlobal {
    indices: [u16; 256],
    masks: Vec<usize>,
    width: usize,
    queries: Vec<Query>,
    groups: Vec<Group>,
    short: bool,
    field: usize,
    // Words of all queries, without the padding of shorter lanes.
    live: usize,
    // Fewer live words than this can be cheaper to follow one by one.
    sparse: usize,
    // Up to this many live one-word queries can be cheaper to repack.
    packed: usize,
    advance: lanes::Advance,
}

struct Group {
    lanes: usize,
    words: usize,
    #[cfg(any(
        feature = "avx2-audit",
        feature = "avx512-audit",
        feature = "neon-audit"
    ))]
    logged: std::sync::Once,
}

impl Group {
    fn new(lanes: usize, words: usize) -> Self {
        Self {
            lanes,
            words,
            #[cfg(any(
                feature = "avx2-audit",
                feature = "avx512-audit",
                feature = "neon-audit"
            ))]
            logged: std::sync::Once::new(),
        }
    }

    // Both the masks and the initial vertical differences must right-align
    // the same queries at the high bit of the group's last word.
    fn padded_lanes<'a>(
        &self,
        remaining: &mut &'a [Query],
    ) -> impl Iterator<Item = (usize, &'a Query, usize)> {
        let (group, rest) = remaining.split_at(self.lanes);
        *remaining = rest;
        let height = self.words * BITS;
        group
            .iter()
            .enumerate()
            .map(move |(lane, q)| (lane, q, height - q.len))
    }
}

#[derive(Clone, Copy)]
struct Query {
    index: usize,
    len: usize,
}

impl Query {
    fn words(self) -> usize {
        self.len.div_ceil(BITS)
    }
}

// The order is longest first. Try full groups, halving for an outlier or
// tail. A wide x86 group can amortize a little more padding across lanes;
// on ARM and in the portable loop, bound each lane individually instead.
fn group_size(rest: &[Query], limit: usize) -> usize {
    let height = rest[0].words();
    // Empty columns must fit the portable schedule even if the original
    // query count suggested a wide kernel.
    let mut lanes = if height == 0 { 8 } else { limit };
    while lanes > 1 {
        if let Some(group) = rest.get(..lanes) {
            let shortest = group[lanes - 1].words();
            if limit == 16 && lanes >= 4 {
                let used: usize = group.iter().map(|q| q.words()).sum();
                if height * lanes - used <= used / 4 {
                    break;
                }
            } else if height - shortest <= height / 4 {
                break;
            }
        }
        lanes /= 2;
    }
    lanes
}

impl IncrementalGlobal {
    /// Prepare any number of queries, including duplicates and empty slices.
    ///
    /// # Errors
    /// Returns [`AlignError::InputTooLong`] if the profile dimensions or
    /// allocation exceed platform limits.
    pub fn new(queries: &[&[u8]]) -> Result<Self, AlignError> {
        let mut order = buffer(queries.len())?;
        order.extend(queries.iter().enumerate().map(|(index, q)| Query {
            index,
            len: q.len(),
        }));
        let mut kernel = lanes::select(queries.len());
        let limit = kernel.lanes;
        let longest = order.iter().map(|q| q.len).max().unwrap_or(0);
        let short = longest <= BITS;
        let mut groups = buffer(if short { 1 } else { order.len() })?;
        if short {
            // Even empty lanes can participate: all their rows are padding.
            groups.push(Group::new(order.len(), 1));
        } else {
            if order.iter().any(|q| q.words() != order[0].words()) {
                order.sort_unstable_by_key(|q| std::cmp::Reverse(q.words()));
            }
            let mut rest = &order[..];
            let mut widest = 0;
            while let Some(first) = rest.first() {
                let words = first.words();
                let lanes = group_size(rest, limit);
                if words != 0 {
                    widest = widest.max(lanes);
                }
                groups.push(Group::new(lanes, words));
                rest = &rest[lanes..];
            }
            // Eight staggered queries might only form pairs. Don't pay for
            // wide-vector code when no group can use it.
            if widest < queries.len().min(8) {
                kernel = lanes::select(widest);
            }
        }
        let width = groups
            .iter()
            .try_fold(0usize, |sum, g| {
                sum.checked_add(g.words.checked_mul(g.lanes)?)
            })
            .ok_or(AlignError::InputTooLong)?;
        let layout = ProfileLayout::new(queries.iter().copied().map(Sequence::new), &[]);
        let size = width
            .checked_mul(layout.rows)
            .ok_or(AlignError::InputTooLong)?;
        let mut masks = buffer(size)?;
        masks.resize(size, 0);
        let mut offset = 0;
        let mut remaining = &order[..];
        for g in &groups {
            for (lane, query, pad) in g.padded_lanes(&mut remaining) {
                // Leading artificial rows have zero Eq and vertical deltas.
                // An incoming +1 passes through and leaves both deltas zero.
                for (i, &byte) in queries[query.index].iter().enumerate() {
                    let row = layout.indices[byte as usize] as usize * width;
                    let bit = pad + i;
                    masks[row + offset + bit / BITS * g.lanes + lane] |= 1 << (bit % BITS);
                }
            }
            offset += g.words * g.lanes;
        }
        let live = Self::words(order.iter());
        Ok(Self {
            indices: layout.indices,
            masks,
            width,
            queries: order,
            groups,
            short,
            field: match longest {
                1..=8 => 8,
                9..=16 => 16,
                _ => 0,
            },
            live,
            sparse: width / kernel.speedup,
            packed: width / kernel.repack,
            advance: kernel.advance,
        })
    }

    /// Start at the empty target. The initial distances are the query lengths.
    ///
    /// # Errors
    /// Returns [`AlignError::InputTooLong`] if the state cannot be allocated.
    pub fn start(&self) -> Result<IncrementalGlobalState<'_>, AlignError> {
        Ok(IncrementalGlobalState {
            profile: Profile::Borrowed(self),
            data: self.initial_data()?,
            len: 0,
            active: self.live,
        })
    }

    /// Start a state that keeps the preparation alive through an [`Arc`].
    ///
    /// Use this instead of [`Self::start`] when a branch must outlive the
    /// caller's handle, for example when moving work to another thread.
    /// Clones share the masks and own independent mutable storage.
    ///
    /// # Errors
    /// Returns [`AlignError::InputTooLong`] if the state cannot be allocated.
    pub fn start_shared(self: &Arc<Self>) -> Result<IncrementalGlobalState<'static>, AlignError> {
        Ok(IncrementalGlobalState {
            profile: Profile::Shared(Arc::clone(self)),
            data: self.initial_data()?,
            len: 0,
            active: self.live,
        })
    }

    // An empty query needs no words and is settled from the start: its
    // distance is the target length.
    fn words<'a>(queries: impl Iterator<Item = &'a Query>) -> usize {
        queries.map(|q| q.words()).sum()
    }

    // Following only the live queries gives up the vector column and inspects
    // every query once per call. Both costs have to fit in the column's.
    #[inline]
    fn sparse(&self, active: usize, bytes: usize) -> bool {
        active == 0
            || active < self.sparse
                && active < self.sparse.saturating_sub(self.queries.len() / bytes.max(1))
    }

    fn initial_data(&self) -> Result<Vec<usize>, AlignError> {
        // A single allocation for the scores and all vertical differences.
        // Each group interleaves one vector of positives and one of negatives.
        let count = self.queries.len();
        let size = count + 2 * self.width;
        let mut data = buffer(size)?;
        data.resize(size, 0);
        let (scores, mut vectors) = data.split_at_mut(count);
        let mut remaining = &self.queries[..];
        for g in &self.groups {
            let (active, rest) = vectors.split_at_mut(2 * g.lanes * g.words);
            vectors = rest;
            for (lane, q, pad) in g.padded_lanes(&mut remaining) {
                scores[q.index] = q.len;
                // Only real rows start at +1. All negative planes and any
                // complete leading padding words already contain zeros.
                let mut i = (pad / BITS) * (2 * g.lanes) + lane;
                if i < active.len() {
                    active[i] = usize::MAX << (pad % BITS);
                    i += 2 * g.lanes;
                    while i < active.len() {
                        active[i] = usize::MAX;
                        i += 2 * g.lanes;
                    }
                }
            }
        }
        Ok(data)
    }

    #[inline]
    fn advance(&self, data: &mut [usize], bytes: &[u8]) {
        for &byte in bytes {
            let offset = self.indices[byte as usize] as usize * self.width;
            let row = &self.masks[offset..offset + self.width];
            (self.advance)(self, data, row);
        }
    }
}

#[derive(Clone)]
enum Profile<'a> {
    Borrowed(&'a IncrementalGlobal),
    Shared(Arc<IncrementalGlobal>),
}

impl Profile<'_> {
    #[inline]
    fn get(&self) -> &IncrementalGlobal {
        match self {
            Self::Borrowed(profile) => profile,
            Self::Shared(profile) => profile,
        }
    }
}

/// A branch of an [`IncrementalGlobal`] computation.
///
/// Cloning copies just the current scores and vertical differences. It neither
/// copies the masks nor stores the target. [`Clone::clone_from`] reuses the
/// destination allocation when it is large enough and adopts the source's
/// preparation. Reading distances and extending a state never allocate.
pub struct IncrementalGlobalState<'a> {
    profile: Profile<'a>,
    data: Vec<usize>,
    len: usize,
    // Words of the queries still live at the last count. Scores identify the
    // individual lanes, so cloning a branch needs no separate list or mutable
    // profile. A settled query stays settled, so an old count is only high.
    active: usize,
}

impl Clone for IncrementalGlobalState<'_> {
    fn clone(&self) -> Self {
        Self {
            profile: self.profile.clone(),
            data: self.data.clone(),
            len: self.len,
            active: self.active,
        }
    }

    fn clone_from(&mut self, source: &Self) {
        self.data.clone_from(&source.data);
        // Resetting a sibling branch needs no reference-count traffic.
        if !matches!((&self.profile, &source.profile),
            (Profile::Shared(a), Profile::Shared(b)) if Arc::ptr_eq(a, b))
        {
            self.profile = source.profile.clone();
        }
        self.len = source.len;
        self.active = source.active;
    }
}

impl IncrementalGlobalState<'_> {
    /// Global distance from each whole query to the **entire** target so far,
    /// in input order. This constant-time view is not a best-so-far score.
    #[inline]
    pub fn distances(&self) -> &[usize] {
        &self.data[..self.profile.get().queries.len()]
    }

    /// Append one target byte. Work depends on the queries, not target length.
    ///
    /// # Errors
    /// Returns [`AlignError::InputTooLong`] without changing the state if the
    /// new target length would exceed `usize::MAX`.
    #[inline]
    pub fn push(&mut self, byte: u8) -> Result<(), AlignError> {
        self.extend(std::slice::from_ref(&byte))
    }

    /// Append all bytes in order, as if by repeated [`Self::push`].
    ///
    /// # Errors
    /// Returns [`AlignError::InputTooLong`] without appending any bytes if the
    /// new target length would exceed `usize::MAX`.
    #[inline]
    pub fn extend(&mut self, bytes: &[u8]) -> Result<(), AlignError> {
        let end = self
            .len
            .checked_add(bytes.len())
            .ok_or(AlignError::InputTooLong)?;
        let profile = self.profile.get();
        // An extension ending before the next checkpoint needs no scheduling
        // unless few words are live. The column leaves settled lanes unchanged.
        if bytes.len() < CHECKPOINT - self.len % CHECKPOINT
            && !profile.sparse(self.active, bytes.len())
        {
            profile.advance(&mut self.data, bytes);
        } else {
            self.append(bytes);
        }
        self.len = end;
        Ok(())
    }

    fn append(&mut self, bytes: &[u8]) {
        let profile = self.profile.get();
        let mut rest = bytes;
        while !rest.is_empty() {
            if self.active == 0 {
                for score in &mut self.data[..profile.queries.len()] {
                    *score += rest.len();
                }
                break;
            }
            if let Some(capacity) = packed::capacity(profile, self.active, rest.len()) {
                // With several packets, compact once more after the first
                // checkpoint so stragglers can share the same registers.
                let split = rest.len() == bytes.len()
                    && self.active > capacity
                    && rest.len() >= 2 * CHECKPOINT;
                let n = if split { CHECKPOINT } else { rest.len() };
                self.active = packed::extend(profile, &mut self.data, self.len, &rest[..n]);
                self.len += n;
                rest = &rest[n..];
                continue;
            }
            if profile.sparse(self.active, rest.len()) {
                self.active = lanes::remaining(profile, &mut self.data, self.len, rest);
                break;
            }
            let n = rest.len().min(CHECKPOINT - self.len % CHECKPOINT);
            profile.advance(&mut self.data, &rest[..n]);
            self.len += n;
            rest = &rest[n..];
            if self.len.is_multiple_of(CHECKPOINT) {
                let live = |q: &&Query| self.len.checked_sub(q.len) != Some(self.data[q.index]);
                self.active = IncrementalGlobal::words(profile.queries.iter().filter(live));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn length_limit_is_atomic_for_live_and_retired_queries() {
        // Repeating an absent byte beyond the longest query leaves both
        // gradients unchanged and every score equal to the target length.
        let queries = [b"abcdefgh".as_slice(); 16];
        let profile = IncrementalGlobal::new(&queries).unwrap();
        for (prefix, expected) in [
            (&[0; 64][..], usize::MAX),
            (&b"abcdefgh".repeat(8)[..], usize::MAX - 8),
        ] {
            let mut state = profile.start().unwrap();
            state.extend(prefix).unwrap();
            let extra = usize::MAX - 64 - state.len;
            state.len += extra;
            for score in &mut state.data[..queries.len()] {
                *score += extra;
            }
            assert!(matches!(
                state.extend(&[0; 65]),
                Err(AlignError::InputTooLong)
            ));
            state.extend(&[0; 64]).unwrap();
            assert_eq!(state.distances(), &[expected; 16]);
            assert!(matches!(state.push(0), Err(AlignError::InputTooLong)));
            state.extend(&[]).unwrap();
            assert_eq!(state.distances(), &[expected; 16]);
        }
    }
}
