//! Retain forward bands at the columns Hirschberg would split. One reverse
//! sweep can certify cuts for many descendants without changing a single tie.

use super::{
    Output, Recovery, TRACE_BYTES, WORD_BITS, append_alignment, split, split_rows, trace_fits,
    trace_fits_budget,
};
use crate::aligner::{AlignError, EqualityPair};
use crate::kernel::{Band, Block, Profile, Sequence, distance_global, global_recording};

struct Site {
    column: usize,
    state: State,
}

enum State {
    Unknown,
    Band {
        first: usize,
        range: std::ops::Range<usize>,
    },
    Cut {
        row: usize,
        score: usize,
    },
}

#[derive(Default)]
pub(super) struct Cuts {
    sites: Vec<Site>,
    history: Vec<Block>,
}

impl Cuts {
    pub fn new(m: usize, n: usize) -> Self {
        if m <= WORD_BITS || n == 1 {
            return Self::default();
        }
        // Estimate the depth at which rectangles fit. Actual query splits can
        // be uneven: an absent site just leaves an ordinary Hirschberg split.
        let mut leaves = 1;
        let max_sites = TRACE_BYTES / (size_of::<Site>() + size_of::<Block>());
        while leaves <= n / 2
            && 2 * leaves <= max_sites
            && !trace_fits(m.div_ceil(leaves).div_ceil(WORD_BITS), n.div_ceil(leaves))
        {
            leaves *= 2;
        }
        let mut sites = Vec::new();
        if sites.try_reserve_exact(leaves - 1).is_err() {
            return Self::default(); // Checkpoints are optional.
        }
        fn plan(sites: &mut Vec<Site>, start: usize, len: usize, leaves: usize) {
            if leaves == 1 {
                return;
            }
            let half = len / 2;
            plan(sites, start, half, leaves / 2);
            sites.push(Site {
                column: start + half,
                state: State::Unknown,
            });
            plan(sites, start + half, len - half, leaves / 2);
        }
        plan(&mut sites, 0, n, leaves);
        Self {
            sites,
            history: Vec::new(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.sites.is_empty()
    }

    pub fn score(
        &mut self,
        profile: &Profile,
        target: Sequence<'_>,
        k: usize,
        blocks: &mut Vec<Block>,
    ) -> Option<usize> {
        if self.is_empty() {
            return distance_global(profile, target, k, blocks);
        }
        let limit = (TRACE_BYTES - self.metadata_bytes()) / size_of::<Block>();
        // A complete in-order plan has 2^depth - 1 sites. Removing every
        // other site starting at zero removes exactly the deepest level.
        // Reserve room for later, shallower cuts before the forward sweep
        // reaches the first descendant. Still try the actual band at the root.
        let width = crate::kernel::checkpoint_width(profile, target.len(), k);
        let keep = (limit / width).max(1);
        while self.sites.len() > keep {
            let mut skip = false;
            self.sites.retain(|_| {
                skip = !skip;
                !skip
            });
        }
        let mut i = 0;
        let next = self.sites[0].column;
        let mut exhausted = false;
        // Every completed pass overwrites every saved offset. No previous
        // attempt is read while the new one is in progress.
        let history = &mut self.history;
        history.clear();
        let end = global_recording(profile, target, k, target.len(), blocks, next, |_, band| {
            let start = history.len();
            let needed = start + band.blocks.len();
            if needed > limit {
                exhausted = true;
                return usize::MAX;
            }
            if needed > history.capacity() {
                // Estimate from the first real band rather than reserving
                // the full budget for a possibly very narrow search.
                let grow = if start == 0 {
                    band.blocks.len().saturating_mul(self.sites.len())
                } else {
                    history.capacity() * 2
                };
                let capacity = grow.max(needed).min(limit);
                if history.try_reserve_exact(capacity - start).is_err() {
                    exhausted = true;
                    return usize::MAX;
                }
            }
            history.extend_from_slice(band.blocks);
            count!(checkpoint_writes: 1, checkpoint_write_bytes: size_of_val(band.blocks));
            self.sites[i].state = State::Band {
                first: band.first,
                range: start..needed,
            };
            i += 1;
            self.sites.get(i).map_or(usize::MAX, |site| site.column)
        });
        if exhausted {
            *self = Self::default();
        }
        end.and_then(|column| column.distance(profile.len, k))
    }

    pub fn resolve(
        &mut self,
        query: &[u8],
        target: &[u8],
        pairs: &[EqualityPair],
        d: usize,
        blocks: &mut Vec<Block>,
    ) -> Result<(), AlignError> {
        let Some(first) = self.sites.first() else {
            return Ok(());
        };
        let (m, n) = (query.len(), target.len());
        let stop = n - first.column;
        #[cfg(edlib_counters)]
        let _phase = crate::counters::Phase::Replay.start();
        let profile = Profile::new(Sequence::reversed(query), pairs)?;
        // Request just the split sites, in reverse traversal order.
        let next = n - self.sites.last().unwrap().column;
        let mut it = self.sites.iter_mut().rev().peekable();
        let history = std::mem::take(&mut self.history);
        global_recording(
            &profile,
            Sequence::reversed(target),
            d,
            stop,
            blocks,
            next,
            |_, right| {
                let s = it.next().unwrap();
                let State::Band {
                    first: saved_first,
                    range,
                } = &s.state
                else {
                    unreachable!()
                };
                let saved = &history[range.clone()];
                count!(checkpoints: 1, checkpoint_bytes: size_of_val(saved));
                let left = Band {
                    first: *saved_first,
                    blocks: saved,
                };
                s.state = {
                    let mut rows = split_rows(m, n, s.column, d, left, right);
                    let (row, score) = rows.next().expect("an optimum crosses every checkpoint");
                    // At the root use the original tie rule. Elsewhere the ancestor
                    // endpoints aren't known yet. Every local optimum extends to a
                    // global optimum, so only a unique global crossing suffices.
                    if s.column == n / 2 || rows.next().is_none() {
                        count!(certified_cuts: 1);
                        State::Cut { row, score }
                    } else {
                        State::Unknown
                    }
                };
                it.peek().map_or(usize::MAX, |s| n - s.column)
            },
        )
        .expect("the optimal reverse band must reach the first checkpoint");
        Ok(())
    }

    fn metadata_bytes(&self) -> usize {
        self.sites.capacity() * size_of::<Site>()
    }

    pub fn append<O: Output>(
        &mut self,
        query: &[u8],
        target: &[u8],
        recovery: &mut Recovery<'_>,
        d: usize,
        origin: (usize, usize, usize),
        output: &mut O,
    ) -> Result<(), AlignError> {
        let (m, n) = (query.len(), target.len());
        let blocks = m.div_ceil(WORD_BITS);
        // Direct recovery preserves the logical split ties even if a
        // descendant cut was ambiguous during the reverse sweep.
        let needs_trace = m != 0 && n != 0 && d > 1;
        if self.is_empty() || !needs_trace || n == 1 || trace_fits(blocks, n) {
            // Keep the original leaf/split boundary (it determines ties). If
            // its rectangle needs the remaining budget, relinquish unused cuts.
            if !self.is_empty()
                && needs_trace
                && !trace_fits_budget(blocks, n, TRACE_BYTES - self.metadata_bytes())
            {
                self.sites = Vec::new();
            }
            return append_alignment(query, target, recovery, d, None, output);
        }
        let (q0, t0, d0) = origin;
        let middle = n / 2;
        let cut = self
            .sites
            .binary_search_by_key(&(t0 + middle), |site| site.column)
            .ok()
            .and_then(|i| match self.sites[i].state {
                State::Cut { row, score } => Some((row - q0, score - d0)),
                _ => None,
            });
        let (row, left) = match cut {
            Some(cut) => cut,
            None => split(query, target, recovery, d, None)?,
        };
        self.append(
            &query[..row],
            &target[..middle],
            recovery,
            left,
            origin,
            output,
        )?;
        self.append(
            &query[row..],
            &target[middle..],
            recovery,
            d - left,
            (q0 + row, t0 + middle, d0 + left),
            output,
        )
    }
}
