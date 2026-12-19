//! Rectangles meet at a query cut. Both target walls are nondecreasing;
//! the old and new target intervals overlap. At the cut, target-only steps
//! can extend the incoming edge. This leaves just two classes of first exit.
//!
//! At the tail of the *first* missing edge, the actual prefix stayed inside,
//! so its cost is at least the restricted score. Charge a suffix bound from
//! that tail, including the omitted step, without forbidding later re-entry.

use super::{Budget, Proof, STEP, alloc, grid::*};

struct Check<'a> {
    proof: &'a Proof,
    delta: i32,
    cut: i32,
    k: usize,
    fuel: &'a mut usize,
}

impl Check<'_> {
    // Retiring a prefix of the incoming column omits query-only and diagonal
    // steps from it, including the diagonal into the first retained row.
    // At the first unresolved lane, keep the entire remaining interval.
    fn above(&mut self, old: &Edge, lo: usize) -> Option<usize> {
        let mut g = old.top;
        for y in old.first..lo {
            let z = (y * W) as i32 - (self.k * STEP) as i32;
            let h = self
                .proof
                .bound(self.k, z, z + W as i32 - 1, self.delta, self.fuel)?;
            let w = old.v[y - old.first];
            // Ignoring all positive deltas is optimistic. Refine only if
            // that does not prove the entire lane safe to discard.
            if g - (w.m.count_ones() as i32) + h < self.cut
                && (0..W).any(|u| g + w.part(u) + h < self.cut)
            {
                return Some(y);
            }
            g += w.sum();
        }
        Some(lo)
    }

    // The far wall omits target-only and diagonal steps. Its last vertex
    // belongs to the next cut. Skip the current (possibly consumed) piece.
    // Return the largest proof deficit, zero when all these exits are safe.
    fn below(&mut self, hi: usize, mut g: i32, horiz: &[H]) -> Option<usize> {
        let z = (hi * W) as i32 - (self.k * STEP) as i32;
        let width = horiz.len() as i32;
        let h = self
            .proof
            .bound(self.k + 1, z - width + 1, z, self.delta, self.fuel)?;
        let mut least = g;
        for d in horiz {
            least = least.min(g);
            g += d.value();
        }
        let mut margin = least + h - self.cut;
        if margin < 0 && margin > -width {
            // The minima of g and h may be far apart. Try shorter ranges
            // before widening. Reconstruct the left scores from the carries.
            margin = i32::MAX;
            for (i, chunk) in horiz.chunks(32).enumerate().rev() {
                let right = z - (32 * i) as i32;
                let h = self.proof.bound(
                    self.k + 1,
                    right - chunk.len() as i32 + 1,
                    right,
                    self.delta,
                    self.fuel,
                )?;
                least = i32::MAX;
                for d in chunk.iter().rev() {
                    g -= d.value();
                    least = least.min(g);
                }
                margin = margin.min(least + h - self.cut);
            }
        }
        Some((-margin).max(0) as usize)
    }
}

pub(super) struct Search<'a> {
    pub q: &'a [u8],
    pub profile: &'a Profile,
    pub proof: Proof,
    pub t: &'a [u8],
}

// Store both the clipped boundary and the walls of the settled rectangle
// that produced it. MAX_LEN/W fits in u16. A full boundary is a restart.
pub(super) struct Site {
    pub edge: Edge,
    pub lo: u16,
    pub hi: u16,
}

impl Site {
    pub fn save(old: &Edge, center: usize, lanes: usize, bytes: &mut usize) -> Option<Self> {
        let mut edge = Edge::default();
        edge.capture(old, center, lanes, bytes)?;
        Some(Self {
            edge,
            lo: old.first as u16,
            hi: old.last() as u16,
        })
    }

    pub fn full(&self) -> bool {
        self.edge.v.len() == usize::from(self.hi - self.lo)
    }
}

impl Search<'_> {
    pub fn certify(
        &self,
        pilot: usize,
        limit: usize,
        path: bool,
        budget: &mut Budget,
    ) -> Option<(usize, Vec<Site>)> {
        let mut sites = Vec::new();
        // The second pass contains the pilot, so a tie with it is safe.
        // The original guide need not be internal after steering or reflection:
        // keep ties with U until we have an equally good recoverable path.
        // For a smaller inclusive cutoff K we only need to exclude <= K.
        let cut = pilot.min(self.proof.upper + 1).min(limit.saturating_add(1));
        let history = if path {
            sites = alloc(self.proof.pieces.len())?;
            budget.history = budget
                .history
                .checked_sub(sites.capacity() * size_of::<Site>())?;
            Some(&mut sites)
        } else {
            None
        };
        let d = self.pass(Some(cut as i32), history, budget)?;
        Some((d, sites))
    }

    // Start again at the source. Widening can lower every later score, so
    // propagate only a settled edge and never reuse a pilot checkpoint.
    pub(super) fn pass(
        &self,
        cut: Option<i32>,
        mut sites: Option<&mut Vec<Site>>,
        budget: &mut Budget,
    ) -> Option<usize> {
        let mut old = Edge::default();
        let mut edge = Edge::default();
        let mut center = 0usize;
        for (k, a) in self.q.chunks(STEP).enumerate() {
            let incoming = center;
            let mut lo = (center / W).saturating_sub(1).max(old.first);
            center = self.proof.pieces[k].end as usize;
            let mut hi = (center.div_ceil(W) + 1)
                .min(self.profile.words)
                .max(old.last());
            let mut check = Check {
                proof: &self.proof,
                delta: self.profile.m as i32 - self.q.len() as i32,
                cut: cut.unwrap_or(0),
                k,
                fuel: &mut budget.transitions,
            };
            if cut.is_some() {
                lo = check.above(&old, lo)?;
            }
            if let Some(sites) = &mut sites {
                let n = self.proof.pieces.len() - k;
                let room = budget.history.checked_sub(super::REFILL_RESERVE)?;
                // Protect a strip at every future join. Price a full restart
                // against that floor, not against the optional wider clips.
                // Splitting the surplus between the remaining groups avoids
                // starving late restarts when the initial walls are wide.
                let room = room / size_of::<V>();
                let each = room / n;
                let floor = each.min(STEP / W);
                let mut lanes = floor.max(each / 2);
                if k % 64 == 0 {
                    let share = floor + (room - floor * n) / n.div_ceil(64);
                    if old.v.len() <= share {
                        lanes = old.v.len();
                    }
                }
                sites.push(Site::save(&old, incoming, lanes, &mut budget.history)?);
            }
            let mut horiz = [RIGHT; STEP];
            let mut left = if cut.is_some() {
                old.extended(hi * W)
            } else {
                0
            };
            let mut start = lo;
            let mut step = 1;
            let mut attempts = 0;
            loop {
                attempts += 1;
                if attempts > 16 {
                    return None;
                }
                let work = 2 * (hi - start) * a.len();
                budget.words = budget.words.checked_sub(work)?;
                count!(words: work, columns: a.len(), rectangle_words: work, rectangle_fills: 1);
                #[cfg(edlib_counters)]
                crate::counters::record(|c| {
                    c.max_rectangle_lanes = c.max_rectangle_lanes.max((hi - lo) as u64);
                    if start != lo {
                        c.extension_words += work as u64;
                    }
                    if cut.is_none() {
                        c.pilot_words += work as u64;
                    }
                });
                if start == lo {
                    edge.from(&old, lo, hi)?;
                    edge.top += a.len() as i32;
                } else {
                    edge.v.try_reserve_exact(hi - start).ok()?;
                    edge.v.resize(hi - lo, DOWN);
                }
                self.profile
                    .fill(a, start, &mut edge.v[start - lo..], &mut horiz);
                if cut.is_none() || hi == self.profile.words {
                    break;
                }
                let short = check.below(hi, left, &horiz[..a.len()])?;
                if short == 0 {
                    break;
                }
                // Extending down cannot feed earlier rows. The old horizontal
                // deltas are exactly the new top boundary. Double the step;
                // moving a row can improve the exit margin by at most two.
                let extra = step.max(short.div_ceil(2 * W)).min(self.profile.words - hi);
                step = 2 * extra;
                start = hi;
                hi += extra;
                left += (extra * W) as i32;
            }
            #[cfg(test)]
            if budget.audit {
                super::tests::audit_block(
                    self,
                    k,
                    &old,
                    &edge,
                    &horiz[..a.len()],
                    cut.unwrap_or(0),
                );
            }
            std::mem::swap(&mut old, &mut edge);
        }
        Some(old.value(self.profile.m) as usize)
    }
}
