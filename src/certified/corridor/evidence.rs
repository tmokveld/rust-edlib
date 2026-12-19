//! Proposals may lose hits. The independent exclusion index may not.

use super::{STEP, alloc};
use crate::certified::witness::{GROUP, Index, SEED, Seed, bucket};
use crate::kernel::Scratch;

const ROWS: usize = STEP / SEED + 1 - GROUP;

#[derive(Default)]
pub(super) struct Piece {
    pub end: u32, // Proposed target cut, never a constraint on competitors.
    pub floor: u32,
    pub skip: u32,
    pub lo: i32,
    pub hi: i32,
    pub suffix: u32, // Lower bound allowing either a cheap placement or a skip.
    pub cheap: u32,  // Conditional on this placement costing less than skip.
}

pub(super) struct Proof {
    pub pieces: Vec<Piece>,
    pub upper: usize,
}

// Vote for the right edge using collinear 12-mers. Overwrites, collisions
// and the bounded search can only affect the quality of the upper bound.
pub(super) fn proposal(a: &[u8], t: &[u8], at: usize, left: &mut usize) -> usize {
    let mut slots = [u16::MAX; 512];
    for i in (0..=a.len() - 12).step_by(3) {
        slots[bucket(&a[i..], 55)] = i as u16;
    }
    let mut best = (0usize, 0isize);
    for reach in [192, 4096] {
        let mut votes = [0u16; 257];
        let lo = at.saturating_sub(reach);
        let hi = (at + a.len() + reach).min(t.len());
        if *left < hi - lo {
            break;
        }
        *left -= hi - lo;
        for (k, word) in t[lo..hi].windows(12).enumerate() {
            let i = slots[bucket(word, 55)] as usize;
            if i >= a.len() || word != &a[i..i + 12] {
                continue;
            }
            let z = (lo + k) as isize - (at + i) as isize;
            if z.unsigned_abs() > reach {
                continue;
            }
            let b = ((z + 4112) / 32) as usize;
            votes[b] += 1;
            let count = votes[b] as usize;
            if count > best.0 || count == best.0 && z.unsigned_abs() < best.1.unsigned_abs() {
                best = (count, z);
            }
        }
        if best.0 >= 2 {
            break;
        }
    }
    (at + a.len())
        .saturating_add_signed(if best.0 >= 2 { best.1 } else { 0 })
        .clamp(at, t.len())
}

pub(super) fn guide(q: &[u8], t: &[u8]) -> Option<(Proof, bool)> {
    let count = q.len().div_ceil(STEP);
    let mut pieces = alloc(count)?;
    let mut work = Scratch::default();
    let mut left = 16 * q.len();
    let (mut j, mut cost) = (0, 0);
    let (mut excess, mut moment) = (0u64, 0u64);
    for (k, a) in q.chunks(STEP).enumerate() {
        let end = if k + 1 == count {
            t.len()
        } else {
            proposal(a, t, j, &mut left)
        };
        // Always finish at the sink. Across a long jump, substitute the
        // entire overlap and pay the gap rather than scoring a huge rectangle.
        let b = &t[j..end];
        // The local query is at most STEP bytes, below certification admission.
        let d = if b.len() > 4096 {
            b.len()
        } else {
            work.distance(a, b).ok()?
        };
        cost += d;
        let x = d.saturating_sub(ROWS) as u64;
        excess += x;
        moment += (2 * k as u64 + 1) * x;
        pieces.push(Piece {
            end: end as u32,
            ..Piece::default()
        });
        j = end;
    }
    // A full piece can earn at most ROWS units of credit. If at least eight
    // blocks of excess center in the final third, settle that end first.
    // This predicts work only; it is never used to exclude a path.
    let reverse = excess >= (8 * STEP) as u64 && 3 * moment > 4 * count as u64 * excess;
    Some((
        Proof {
            pieces,
            upper: cost.min(q.len().max(t.len())),
        },
        reverse,
    ))
}

// Any placement costing <= k has rows.len()-k distinct witnesses. Both
// endpoints must be in that many hulls expanded by k. Try the largest k
// for which absence is proved or the whole envelope fits one infix test.
fn price(
    piece: &mut Piece,
    a: &[u8],
    t: &[u8],
    start: usize,
    rows: &[Seed],
    work: &mut Scratch,
) -> Option<()> {
    let mut lows = [0i32; ROWS];
    let mut highs = lows;
    let mut n = 0;
    for r in rows {
        if r.lo <= r.hi {
            lows[n] = r.lo;
            highs[n] = r.hi;
            n += 1;
        }
    }
    lows[..n].sort_unstable();
    highs[..n].sort_unstable();
    for k in (0..rows.len()).rev() {
        let need = rows.len() - k;
        let skip = k + 1;
        if need > n || lows[need - 1] - k as i32 > highs[n - need] + k as i32 {
            piece.floor = skip as u32;
            piece.skip = skip as u32;
            break;
        }
        let lo = lows[need - 1] - k as i32;
        let hi = highs[n - need] + k as i32;
        let l = start.saturating_add_signed(lo as isize).min(t.len());
        let r = (start + a.len())
            .saturating_add_signed(hi as isize)
            .min(t.len());
        if r - l > 2 * a.len() {
            continue;
        }
        // A cheaper infix weakens the floor but still localizes every
        // placement costing less than skip to the closed diagonal hull.
        let d = work.infix(a, &t[l..r], k).ok()?.unwrap_or(skip);
        piece.floor = d as u32;
        piece.skip = skip as u32;
        piece.lo = lo;
        piece.hi = hi;
        break;
    }
    Some(())
}

impl Proof {
    // Reflect the piecewise-linear proposal onto regular query cuts before
    // building any evidence. A partial tail shifts every interior cut by the
    // same amount. The reversed script still proves U, possibly outside R.
    pub fn mirror(&mut self, n: usize, m: usize) {
        let last = self.pieces.len() - 1;
        let offset = n - last * STEP;
        let mut left = 0;
        for p in &mut self.pieces[..last] {
            let right = p.end as usize;
            let y = left + (right - left) * offset / STEP;
            p.end = (m - y) as u32;
            left = right;
        }
        self.pieces[..last].reverse();
    }

    pub fn build(&mut self, q: &[u8], t: &[u8], fuel: &mut usize) -> Option<()> {
        // Partition witnesses covered a different horizon. Re-index through
        // U, never using missing hits from an incomplete or narrower scan.
        let strip = (q.len() / 4).clamp(8192, 131072).next_power_of_two();
        let mut index = Index::for_prices(strip, 32 * (q.len() + t.len()))?;
        let mut work = Scratch::default();
        for start in (0..q.len()).step_by(strip) {
            let end = (start + strip).min(q.len());
            let Some(rows) = index.prices(q, t, start..end, self.upper).ok()? else {
                continue;
            };
            for i in (start..end).step_by(STEP) {
                let a = &q[i..(i + STEP).min(end)];
                let first = (i - start) / SEED;
                let count = (a.len() / SEED).saturating_sub(GROUP - 1);
                price(
                    &mut self.pieces[i / STEP],
                    a,
                    t,
                    i,
                    &rows[first..first + count],
                    &mut work,
                )?;
            }
        }
        self.chain(t.len() as i32 - q.len() as i32, fuel)
    }

    // A cheap placement localized by the infix test gives a second
    // estimate for its *start*, independent of drift in earlier votes.
    // Cap the intervening cuts from the right, then raise them from the
    // left. This allows a long query-only run to use equal target cuts.
    // Only move the pilot: neither the original attainable upper bound
    // nor the evidence about competitors depends on the new cut positions.
    pub(super) fn steer(&mut self) {
        let mut right = self.pieces.last().unwrap().end;
        for k in (1..self.pieces.len()).rev() {
            let p = &self.pieces[k];
            let mut j = self.pieces[k - 1].end;
            if p.floor < p.skip {
                let i = (k * STEP) as i32;
                if !(p.lo..=p.hi).contains(&(j as i32 - i)) {
                    j = (i + (p.lo + p.hi) / 2).max(0) as u32;
                }
                right = j.min(right);
            }
            self.pieces[k - 1].end = j.min(right);
        }
        let mut left = 0;
        for p in &mut self.pieces {
            left = left.max(p.end);
            p.end = left;
        }
    }

    // A cheap placement confines BOTH endpoints to its hull. Before it
    // we pay to reach the hull; afterwards we can start the next bound
    // anywhere inside it. Those charges never overlap the piece itself.
    pub(super) fn chain(&mut self, delta: i32, fuel: &mut usize) -> Option<()> {
        let mut suffix = 0;
        for k in (0..self.pieces.len()).rev() {
            let a = &self.pieces[k];
            suffix += a.skip;
            if a.floor < a.skip {
                let cheap = a.floor + self.bound(k + 1, a.lo, a.hi, delta, fuel)? as u32;
                self.pieces[k].cheap = cheap;
                suffix = suffix.min(cheap);
            }
            self.pieces[k].suffix = suffix;
        }
        (suffix as usize <= self.upper).then_some(())
    }

    pub fn lower(&self) -> usize {
        self.pieces[0].suffix as usize
    }

    // Starting at any diagonal in [l,r], the remaining script either pays
    // every skip price or reaches a first cheaper piece. Before that event
    // both drift and skipped edits are due, but can overlap. After it, add
    // the disjoint suffix floor. k excludes any partly consumed piece.
    pub fn bound(&self, k: usize, l: i32, r: i32, delta: i32, fuel: &mut usize) -> Option<i32> {
        let gap = (delta - r).max(l - delta).max(0);
        let Some(first) = self.pieces.get(k) else {
            return Some(gap);
        };
        let scalar = gap.max(first.suffix as i32);
        let mut spent = 0;
        let mut best = i32::MAX;
        for a in &self.pieces[k..] {
            *fuel = fuel.checked_sub(1)?;
            // suffix[k] <= skip[k] + suffix[k+1], so this cannot decrease.
            if spent + a.suffix as i32 >= best {
                return Some(best.max(scalar));
            }
            if a.skip > a.floor {
                let drift = (a.lo - r).max(l - a.hi);
                best = best.min(spent.max(drift) + a.cheap as i32);
                if best <= scalar {
                    return Some(scalar);
                }
            }
            spent += a.skip as i32;
        }
        Some(scalar.max(best.min(spent)))
    }
}
