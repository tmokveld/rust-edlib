//! Recover backwards from the certified sink. A narrow refill is acceptable
//! only at the required cost; otherwise grow it or decline the whole attempt.

use super::{Budget, REFILL_RESERVE, STEP, forward::Site, grid::*};
use crate::{EditOperation as Op, RunAlignment, aligner::global::common_end, path::Output};

const MAX_LANES: usize = 1024;

// At row y of the incoming boundary, a continuation at price g requires
// D(y) + |width - (j - y)| <= g. D(y)-y cannot increase, D(y)+y cannot
// decrease. Thus one sample can exclude every preceding or following row.
// For the far wall allow another STEP rows: crossing y+STEP within this
// block costs at least D(y), and the remaining length imbalance there is
// at least width + y - j. No path to j ever needs a row past j itself.
fn window(base: &Edge, site: &Site, width: usize, j: usize, g: i32) -> (usize, usize) {
    let mut lo = (site.lo as usize).max(base.first);
    let mut hi = (site.hi as usize).min(j.div_ceil(W));
    let mut price = base.top;
    for (y, lane) in (base.first + 1..).zip(&base.v) {
        price += lane.sum();
        let drift = width as i32 - j as i32 + (y * W) as i32;
        if price - drift > g {
            lo = lo.max(y);
        }
        if price + drift > g {
            hi = hi.min(y + STEP / W);
            break;
        }
    }
    (lo, hi)
}

// A clipped join did not attain the required cost. Restart at the nearest
// full boundary. Narrow its settled rectangles only for this known endpoint:
// every prefix reaching it at g survives, including ties. Record the new
// walls together with the new signs so another restart uses the same grid.
// The two rolling edges are forward scratch, never retained as history.
fn restore(
    q: &[u8],
    profile: &Profile,
    sites: &mut [Site],
    j: usize,
    g: i32,
    budget: &mut Budget,
) -> Option<Edge> {
    let k = sites.len() - 1;
    if sites[k].full() {
        return None;
    }
    let start = sites[..k].iter().rposition(Site::full)?;
    let (prefix, suffix) = sites.split_at_mut(start + 1);
    let end = q.len().min((k + 1) * STEP);
    let mut prior = Edge::default();
    let mut next = Edge::default();
    for (offset, site) in suffix.iter_mut().enumerate() {
        let i = start + offset;
        let base = if i == start {
            &prefix[start].edge
        } else {
            &prior
        };
        let (lo, hi) = window(base, site, end - i * STEP, j, g);
        let work = 2 * STEP * hi.checked_sub(lo)?;
        budget.words = budget.words.checked_sub(work)?;
        next.from(base, lo, hi)?;
        next.top += STEP as i32;
        profile.fill(
            &q[i * STEP..(i + 1) * STEP],
            lo,
            &mut next.v,
            &mut [RIGHT; STEP],
        );
        count!(words: work, replay_words: work, columns: STEP, recomputed_columns: STEP,
               refill_words: work);
        // Reinvest freed storage in earlier joins along the new diagonal.
        // The cursor is a prediction only; every join must still match g.
        if i + 1 < k {
            let room = budget.history.checked_sub(REFILL_RESERVE)?;
            let lanes = site.edge.v.len() + room / (k - i - 1) / size_of::<V>();
            let center = j.saturating_sub((k - i) * STEP);
            site.edge
                .capture(&next, center, lanes, &mut budget.history)?;
            site.lo = lo as u16;
            site.hi = hi as u16;
        }
        std::mem::swap(&mut prior, &mut next);
    }
    Some(prior)
}

pub(super) fn trace(
    q: &[u8],
    t: &[u8],
    profile: &Profile,
    mut sites: Vec<Site>,
    d: usize,
    mut budget: Budget,
) -> Option<RunAlignment> {
    // A single structural gap can cost many thousands of edits but emit
    // one run. Let Output grow fallibly instead of reserving two per edit.
    let mut runs = Vec::new();
    let mut tile = Vec::new();
    let (mut j, mut g) = (t.len(), d as i32);
    for k in (0..sites.len()).rev() {
        let a = &q[k * STEP..q.len().min((k + 1) * STEP)];
        let mut left = &sites[k].edge;
        let mut restored = None;
        count!(checkpoints: 1, checkpoint_bytes: left.v.len() * size_of::<V>());
        let bottom = j.div_ceil(W);
        let initial = a.len().div_ceil(W) + 2;
        let mut count = initial;
        let mut retry = false;
        let top = loop {
            if retry {
                if restored.is_some() {
                    return None;
                }
                // The failed rectangle contributes no signs to the retry.
                // Do not let a speculative doubling monopolize history while
                // restore can still buy earlier joins along the new path.
                if tile.capacity() > REFILL_RESERVE / size_of::<V>() {
                    tile = Vec::new();
                }
                count = initial;
                restored = Some(restore(q, profile, &mut sites, j, g, &mut budget)?);
                left = restored.as_ref()?;
            }
            let cap = MAX_LANES.min(budget.history / size_of::<V>() / (a.len() + 1));
            count = count.min(cap);
            let top = bottom.saturating_sub(count).max(left.first);
            if j < top * W {
                retry = true;
                continue;
            }
            let width = bottom - top;
            budget.refill = budget.refill.checked_sub(width * a.len() * 2)?;
            let cells = (a.len() + 1) * width;
            if tile.len() < cells {
                tile.try_reserve_exact(cells - tile.len()).ok()?;
                if tile.capacity() > budget.history / size_of::<V>() {
                    return None;
                }
                tile.resize(cells, DOWN);
            }
            let active = &mut tile[..width];
            let n = width.min(left.last().saturating_sub(top));
            active[n..].fill(DOWN);
            if n > 0 {
                let offset = top - left.first;
                active[..n].copy_from_slice(&left.v[offset..offset + n]);
            }
            count!(words: width * a.len() * 2, replay_words: width * a.len() * 2,
                columns: a.len(), recomputed_columns: a.len(), refill_attempts: 1,
                refill_words: width * a.len() * 2);
            profile.record(a, top, width, &mut tile[..cells]);
            let active = &tile[cells - width..cells];
            let mut got = left.extended(top * W) + a.len() as i32;
            if let Some((tail, rest)) = active.split_last() {
                got += rest.iter().map(|v| v.sum()).sum::<i32>() + tail.part(j - (bottom - 1) * W);
            }
            if got == g {
                break top;
            }
            retry = top == left.first || count == cap;
            if !retry {
                count *= 2;
            }
        };

        // Within this exact rectangle unit neighbor differences suffice for
        // traceback. Only the two checkpoint joins need absolute scores.
        let mut x = a.len();
        let width = bottom - top;
        while x != 0 && j > top * W {
            // A literal match always admits a diagonal predecessor. Don't
            // extend past the paid top edge or the incoming checkpoint.
            let same = common_end::<true>(&a[..x], &t[top * W..j]);
            if same != 0 {
                runs.append_run(0, Op::Match, same).ok()?;
                x -= same;
                j -= same;
                if x == 0 || j == top * W {
                    break;
                }
            }
            // A positive vertical difference certifies a target-only step.
            // Otherwise query-only beats substitution iff the previous
            // column's vertical difference is negative. Ties are legal.
            let at = x * width + (j - 1) / W - top;
            let mask = 1u128 << ((j - 1) % W);
            let op = if tile[at].p & mask != 0 {
                j -= 1;
                Op::Delete
            } else if tile[at - width].m & mask != 0 {
                x -= 1;
                Op::Insert
            } else {
                x -= 1;
                j -= 1;
                Op::Mismatch
            };
            runs.append_run(0, op, 1).ok()?;
            g -= 1;
        }
        runs.append_run(0, Op::Insert, x).ok()?;
        g -= x as i32;
        // Anything beyond the retained edge used a paid vertical extension.
        let stop = j.min(left.last() * W);
        runs.append_run(0, Op::Delete, j - stop).ok()?;
        g -= (j - stop) as i32;
        j = stop;
        if left.value(stop) != g {
            return None;
        }
        budget.history += sites.pop()?.edge.v.capacity() * size_of::<V>();
    }
    if g != 0 || j != 0 {
        return None;
    }
    runs.reverse();
    Some(RunAlignment {
        score: d,
        target: 0..t.len(),
        runs,
    })
}
