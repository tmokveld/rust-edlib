//! On cores below 64 KiB one index can cover every target start. Reuse it
//! for scheduling and exclusion, but never treat a guide hit as a constraint.

use super::evidence::{Piece, Proof, proposal};
use super::{Answer, Budget, STEP, alloc, finish, forward::Search, grid::Profile};
use crate::aligner::global::common_end;
use crate::certified::witness::{SEED, bucket, cone};

// Two bytes per chain head. Charge every extra collision to the same
// finite visit allowance; equality still requires checking the literal.
const BINS: usize = 1 << 14;
const SHIFT: u32 = 64 - BINS.ilog2();
const RADIUS: i32 = 32;

struct Index<'a> {
    t: &'a [u8],
    heads: Vec<u16>,
    links: Vec<u16>,
    left: usize,
}

impl<'a> Index<'a> {
    fn new(t: &'a [u8], left: usize) -> Option<Self> {
        // The admission gate guarantees one-based starts fit; zero ends a chain.
        debug_assert!(t.len() <= u16::MAX as usize);
        let mut heads = alloc(BINS)?;
        heads.resize(BINS, 0);
        let mut links = alloc(t.len().saturating_sub(SEED - 1))?;
        for (j, word) in t.windows(SEED).enumerate() {
            let head = &mut heads[bucket(word, SHIFT)];
            links.push(*head);
            *head = j as u16 + 1;
        }
        Some(Self {
            t,
            heads,
            links,
            left,
        })
    }

    // Every traversal charges even collisions. An interrupted chain declines
    // the entire attempt, never proving that a placement is absent.
    #[inline]
    fn pop(&mut self, link: &mut u16) -> Option<usize> {
        self.left = self.left.checked_sub(1)?;
        count!(witness_visits: 1);
        let j = *link as usize - 1;
        *link = self.links[j];
        Some(j)
    }

    fn suggest(&mut self, a: &[u8], j: usize, scans: &mut usize) -> Option<usize> {
        // Prefer two agreeing local probes. Beyond the vote window, also
        // accept agreement from two individually unique target occurrences.
        let mut seen = [0u64; 4];
        let mut distant = None;
        for back in [12, 28, 44, 60] {
            let x = a.len() - back;
            let word = &a[x..x + 12];
            let mut link = self.heads[bucket(word, SHIFT)];
            let mut hits = 0;
            let mut end = 0;
            while link != 0 {
                let y = self.pop(&mut link)?;
                if !self.t[y..].starts_with(word) {
                    continue;
                }
                hits += 1;
                end = y + back;
                let dz = y as isize - (j + x) as isize;
                if dz.unsigned_abs() > 96 {
                    continue;
                }
                let k = (dz + 96) as usize;
                let mask = 1u64 << (k % 64);
                let bits = &mut seen[k / 64];
                // One probe cannot see the same target start twice.
                if *bits & mask != 0 {
                    return Some((y + back).min(self.t.len()));
                }
                *bits |= mask;
            }
            if hits == 1 && end.abs_diff(j + a.len()) > 96 {
                if distant == Some(end) {
                    return Some(end.clamp(j, self.t.len()));
                }
                distant = Some(end);
            }
        }
        Some(proposal(a, self.t, j, scans))
    }

    fn guide(&mut self, q: &[u8]) -> Option<Proof> {
        let count = q.len().div_ceil(STEP);
        let mut pieces = alloc(count)?;
        let mut scans = 16 * q.len();
        let mut j = 0;
        for (k, a) in q.chunks(STEP).enumerate() {
            j = if k + 1 == count {
                self.t.len()
            } else {
                self.suggest(a, j, &mut scans)?
            };
            pieces.push(Piece {
                end: j as u32,
                ..Piece::default()
            });
        }
        Some(Proof {
            pieces,
            upper: q.len().max(self.t.len()),
        })
    }

    // A zero-cost placement is a contiguous literal match. If the longest
    // in-cone match has length r, the next r+1 query bytes must pay an edit.
    // Without an exact seed charge the whole seed, not each overlapping start.
    fn floor(&mut self, mut a: &[u8], mut i: usize, (lo, hi): (i32, i32)) -> Option<u32> {
        let mut floor = 0;
        while a.len() >= SEED {
            let mut longest = 0;
            let mut link = self.heads[bucket(a, SHIFT)];
            while link != 0 {
                let j = self.pop(&mut link)?;
                let z = j as i32 - i as i32;
                if z < lo || z > hi || self.t[j..j + SEED] != a[..SEED] {
                    continue;
                }
                let extra = common_end::<false>(&a[SEED..], &self.t[j + SEED..]);
                self.left = self.left.checked_sub(extra)?;
                longest = longest.max(SEED + extra);
                if longest == a.len() {
                    return Some(floor);
                }
            }
            let take = (longest + 1).max(SEED);
            a = &a[take..];
            i += take;
            floor += 1;
        }
        Some(floor)
    }

    // Count disjoint seeds with no in-cone hit outside the neighborhood.
    // A cheaper placement must match one locally, so BOTH endpoint diagonals
    // are within count-1 of that neighborhood. This overlaps the floor: take max.
    fn price(&mut self, a: &[u8], i: usize, (lo, hi): (i32, i32), center: i32) -> Option<u32> {
        let mut count = 0;
        'row: for (x, word) in a.chunks_exact(SEED).enumerate() {
            let mut link = self.heads[bucket(word, SHIFT)];
            while link != 0 {
                let j = self.pop(&mut link)?;
                let z = j as i32 - (i + x * SEED) as i32;
                if lo <= z && z <= hi && (z - center).abs() > RADIUS && self.t[j..j + SEED] == *word
                {
                    continue 'row;
                }
            }
            count += 1;
        }
        Some(count)
    }

    fn build(&mut self, q: &[u8], proof: &mut Proof, fuel: &mut usize) -> Option<()> {
        let span = cone(q.len(), self.t.len(), proof.upper);
        let mut j = 0;
        for (k, a) in q.chunks(STEP).enumerate() {
            let i = k * STEP;
            let center = j - i as i32;
            let p = &mut proof.pieces[k];
            j = p.end as i32;
            p.floor = self.floor(a, i, span)?;
            p.skip = self.price(a, i, span, center)?.max(p.floor);
            let radius = RADIUS + p.skip as i32 - 1;
            p.lo = center - radius;
            p.hi = center + radius;
        }
        proof.chain(self.t.len() as i32 - q.len() as i32, fuel)
    }
}

pub(super) fn solve(
    q: &[u8],
    t: &[u8],
    limit: usize,
    path: bool,
    upper: usize,
    mut budget: Budget,
) -> Option<Answer> {
    let profile = Profile::new(t)?;
    let mut index = measure!(guide_ns, Index::new(t, 32 * (q.len() + t.len())))?;
    let proof = measure!(guide_ns, index.guide(q))?;
    let mut search = Search {
        q,
        t,
        profile: &profile,
        proof,
    };
    // These cuts are unscored. Both the pilot and an external script can
    // tighten the witness cone, but only the pilot is inside the corridor.
    // Keep its actual score separate so certification retains ties at upper.
    let pilot = measure!(pilot_ns, search.pass(None, None, &mut budget))?;
    search.proof.upper = search.proof.upper.min(pilot).min(upper);
    measure!(
        evidence_ns,
        index.build(q, &mut search.proof, &mut budget.transitions)
    )?;
    drop(index);
    if search.proof.lower() > limit {
        return Some(Answer::Miss);
    }
    finish(search, pilot, limit, path, budget)
}

#[cfg(test)]
mod tests;
