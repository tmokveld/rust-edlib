//! Speculative global cuts, certified without assuming that a seed lies on
//! an optimal path. Split any competing script at the same query positions,
//! assigning each target-only step once. To beat our script it must beat at
//! least one piece, possibly at completely different target coordinates.

use super::Answer;
use super::witness::{GROUP, Index, SEED, Seed, bucket, cone};
use crate::aligner::global::common_end;
use crate::kernel::Scratch;
use crate::path::{Output, Recovery};
use crate::{AlignError, EditOperation, RunAlignment};

const MIN_LEN: usize = 64 * 1024;
pub(super) const MAX_LEN: usize = 1 << 20;
const TILE: usize = 256;
const MAX_TILE: usize = 8192;
const _: () = {
    assert!(MIN_LEN / 4 >= MAX_TILE + TILE);
    assert!(MAX_LEN / 4 / SEED < u16::MAX as usize);
    // Every span, including a reopened span, is at most MAX_TILE. Placement
    // or the final tail adds at most one tile. No local score can re-enter
    // certification, which requires *both* dimensions to reach 16 KiB.
    assert!(MAX_TILE + TILE < 16 * 1024);
};

// Sample every sixteenth seed. The dispatcher uses this only to refuse
// speculation: a hash collision says nothing about the score.
pub(super) fn repetitive(q: &[u8]) -> bool {
    let mut counts = [0u8; 1024];
    let shift = 64 - counts.len().ilog2();
    q.chunks_exact(16 * SEED).any(|word| {
        let count = &mut counts[bucket(word, shift)];
        *count += 1;
        *count == 32
    })
}

type Cut = (usize, usize);

// Prefer a cut inside a literal match. This proposes an upper bound only.
fn cut(q: &[u8], t: &[u8], seeds: &[Seed], (i, j): Cut, span: usize) -> Option<Cut> {
    if q.len() - i <= span + TILE {
        return Some((q.len(), t.len()));
    }
    let mut alternative = None;
    for (k, seed) in seeds.iter().enumerate().skip(span / SEED).take(TILE / SEED) {
        let x = i + k * SEED;
        if x + TILE > q.len() {
            break;
        }
        if seed.lo > seed.hi {
            continue;
        }
        let y = (x as i32 + seed.lo) as usize;
        if y < j + SEED {
            continue;
        }
        if q[x - SEED..x] == t[y - SEED..y] {
            return Some((x, y));
        }
        // Regularly spaced edits can leave no 16-byte match anywhere.
        if q[x - 2..x] == t[y - 2..y] {
            alternative = Some((x, y));
        }
    }
    alternative
}

// Each endpoint lies in at least seeds.len() - lost distinct row hulls
// expanded by k. Clip before expansion, then take the Lth smallest left
// and Lth largest right. Ties count; holes only add false positives.
#[inline(never)]
fn supported(
    seeds: &[Seed],
    (k, lost): (usize, usize),
    (left, right): (i32, i32),
) -> Option<(i32, i32)> {
    let need = seeds.len() - lost;
    let mut rows = [(0, 0); (MAX_TILE + TILE) / SEED];
    let mut count = 0;
    for seed in seeds {
        let lo = seed.lo.max(left);
        let hi = seed.hi.min(right);
        if lo <= hi {
            rows[count] = (lo, hi);
            count += 1;
        }
    }
    if count < need {
        return None;
    }
    let rows = &mut rows[..count];
    let lo = rows.select_nth_unstable_by_key(need - 1, |r| r.0).1.0 - k as i32;
    let hi = rows.select_nth_unstable_by_key(count - need, |r| r.1).1.1 + k as i32;
    (lo <= hi).then_some((lo, hi))
}

// Exclude any cheaper placement, not just a cheaper alignment between cuts.
// A witness at diagonal z bounds BOTH endpoint diagonals by z +/- k, since
// changing diagonal costs at least one per step. No witness also suffices.
// A still-wide window is inconclusive, not a negative infix result.
fn cheaper(
    q: &[u8],
    t: &[u8],
    seeds: &[Seed],
    i: usize,
    (k, lost): (usize, usize),
    n: usize,
    work: &mut Scratch,
) -> Result<Option<bool>, AlignError> {
    debug_assert!(k <= lost && lost + GROUP <= q.len() / SEED);
    let (mut lo, mut hi) = (i32::MAX, i32::MIN);
    for seed in seeds {
        lo = lo.min(seed.lo);
        hi = hi.max(seed.hi);
    }
    if lo > hi {
        return Ok(Some(false));
    }
    let mut start = i.saturating_add_signed(lo as isize - k as isize);
    let mut end = (i + q.len())
        .saturating_add_signed(hi as isize + k as isize)
        .min(t.len());
    if end - start > 2 * q.len() {
        let budget = n.min(t.len()) / SEED;
        let Some((a, b)) = supported(seeds, (k, lost), cone(n, t.len(), budget)) else {
            return Ok(Some(false));
        };
        start = i.saturating_add_signed(a as isize);
        end = (i + q.len()).saturating_add_signed(b as isize).min(t.len());
        if end - start > 2 * q.len() {
            return Ok(None);
        }
    }
    Ok(Some(work.infix(q, &t[start..end], k)?.is_some()))
}

fn piece(
    q: &[u8],
    t: &[u8],
    seeds: &[Seed],
    (i, j): Cut,
    (x, y): Cut,
    work: &mut Scratch,
    losses_per_edit: usize,
) -> Result<Option<usize>, AlignError> {
    count!(partition_pieces: 1);
    let (a, b) = (&q[i..x], &t[j..y]);
    debug_assert!((TILE..=MAX_TILE + TILE).contains(&a.len()));
    let count = a.len() / SEED + 1 - GROUP;
    // The outer pieces have one pinned end and need no seed lower bound.
    let cap = if i == 0 || x == q.len() {
        a.len() / 4
    } else {
        // To disprove a price d we need to cover only prices through
        // d-1. Require at least one surviving indexed start at that price.
        count.div_ceil(losses_per_edit)
    };
    let Some(d) = work.global(a, b, cap)? else {
        return Ok(None);
    };
    let Some(k) = d.checked_sub(1) else {
        return Ok(Some(0));
    };
    let excluded = if i == 0 {
        work.anchored::<false>(a, t, k)?.is_none()
    } else if x == q.len() {
        work.anchored::<true>(a, t, k)?.is_none()
    } else {
        cheaper(
            a,
            t,
            &seeds[..count],
            i,
            (k, k * losses_per_edit),
            q.len(),
            work,
        )? == Some(false)
    };
    Ok(excluded.then_some(d))
}

// Short literal seeds collide often on low-entropy text. This sample
// selects only the index. Every hit must match the actual input bytes.
fn binary_sample(q: &[u8]) -> bool {
    let sample = &q[..128];
    let x = sample[0];
    let Some(&y) = sample.iter().find(|&&c| c != x) else {
        return false;
    };
    sample.iter().all(|&c| c == x || c == y)
}

// A failed proof discards the entire candidate, including partial cuts.
// In particular, it is not evidence that the caller's cutoff was missed.
fn solve(
    q: &[u8],
    t: &[u8],
    ceiling: usize,
    mut cuts: Option<&mut Vec<(Cut, usize)>>,
) -> Option<Answer> {
    let n = q.len().min(t.len());
    let budget = n / SEED;
    // Keep the original query strip, including room for reopened cuts.
    // The target envelope only needs to contain paths through the ceiling.
    let horizon = budget.min(ceiling);
    if n < MIN_LEN || q.len().max(t.len()) > MAX_LEN || q.len().abs_diff(t.len()) > horizon {
        return None;
    }
    // For adjacent exact pairs, assign each edit to one seed or to
    // the partial tail. An edit disrupts at most two indexed pairs.
    // Any two adjacent zero-cost seeds occur contiguously. Thus at
    // price k, at least count-2k distinct starting rows survive, even
    // when their literal seed values repeat.
    let paired = cuts.is_none() && binary_sample(q);
    let losses_per_edit = if paired { 2 } else { 1 };
    let mut score = 0;
    let mut pos = (0, 0);
    let mut joins = 64usize;
    let mut index = Index::for_partition(2 * budget)?;
    let mut work = Scratch::default();
    while pos.0 < q.len() {
        let start = pos.0;
        let end = (start + 2 * budget).min(q.len());
        let seeds = if paired {
            index.adjacent(q, t, start..end, horizon)?
        } else {
            index.witnesses(q, t, start..end, horizon)?
        };
        // Scores need no cut vector. Retain only the recent boundaries of
        // this strip, with their cumulative (not per-piece) costs.
        const LOOKBACK: usize = 8;
        let mut recent = [(pos, score); LOOKBACK];
        let mut saved = 0;
        // Leave room to retry a longer piece before rebuilding the index.
        while pos.0 < q.len() && (end == q.len() || pos.0 + MAX_TILE + TILE <= end) {
            let mut span = TILE;
            let obstruction = pos.0;
            let mut reopened = 0;
            loop {
                let window = &seeds[(pos.0 - start) / SEED..];
                let next = cut(q, t, window, pos, span);
                if let Some(next) = next
                    && let Some(d) =
                        piece(q, t, window, pos, next, &mut work, losses_per_edit).ok()?
                {
                    if reopened != 0 {
                        saved = 0;
                    }
                    recent[saved % LOOKBACK] = (pos, score);
                    saved += 1;
                    score += d;
                    // Every path within the horizon owes at least this
                    // much on the certified prefix alone. This excludes
                    // the caller's budget only if the scan covered it.
                    if score > horizon {
                        return (horizon == ceiling).then_some(Answer::Miss);
                    }
                    if let Some(cuts) = &mut cuts {
                        cuts.try_reserve(1).ok()?;
                        cuts.push((next, d));
                    }
                    pos = next;
                    break;
                }
                if span < MAX_TILE && next.is_none_or(|p| p.0 < q.len()) {
                    span *= 2;
                    continue;
                }
                // Try the last boundary first. If several cuts landed on
                // one copy of a repeat, reprice them together. In either
                // case the replacement must pass the full proof and cross
                // the ORIGINAL obstruction by a tile or reach the sink.
                let back = if reopened == 0 {
                    saved.min(1)
                } else {
                    saved.min(LOOKBACK)
                };
                if back <= reopened {
                    return None;
                }
                joins = joins.checked_sub(1)?;
                let (prior, cost) = recent[(saved - back) % LOOKBACK];
                span = (obstruction - prior.0 + TILE).next_power_of_two();
                if span > MAX_TILE {
                    return None;
                }
                count!(partition_reopens: 1);
                if let Some(cuts) = &mut cuts {
                    cuts.truncate(cuts.len() - (back - reopened));
                }
                score = cost;
                pos = prior;
                reopened = back;
            }
        }
    }
    Some(Answer::Score(score))
}

// The index is gone before any runs are allocated. Replay into a single
// coalescing output and reuse the same trace storage across known-score cuts.
fn replay(q: &[u8], t: &[u8], score: usize, cuts: Vec<(Cut, usize)>) -> Option<RunAlignment> {
    let mut runs = Vec::new();
    runs.try_reserve_exact(2 * score + 1).ok()?; // At most one more match run than edits.
    let mut recovery = Recovery::pieces();
    let (mut i, mut j) = (0, 0);
    for ((x, y), d) in cuts {
        let (a, b) = (&q[i..x], &t[j..y]);
        // Zero and one edit already have direct recovery. For larger
        // distances, cancel free matching ends before refilling the trace.
        let (prefix, suffix) = if d > 1 {
            let prefix = common_end::<false>(a, b);
            (prefix, common_end::<true>(&a[prefix..], &b[prefix..]))
        } else {
            (0, 0)
        };
        if prefix != 0 {
            runs.append_run(0, EditOperation::Match, prefix).ok()?;
        }
        recovery
            .append(
                &q[i + prefix..x - suffix],
                &t[j + prefix..y - suffix],
                d,
                &mut runs,
            )
            .ok()?;
        if suffix != 0 {
            runs.append_run(0, EditOperation::Match, suffix).ok()?;
        }
        (i, j) = (x, y);
    }
    Some(RunAlignment {
        score,
        target: 0..t.len(),
        runs,
    })
}

// The caller chooses admission (slack, expected work and repetitiveness).
// A miss needs a certified lower bound exceeding the inclusive limit.
pub(super) fn attempt(q: &[u8], t: &[u8], limit: usize, path: bool) -> Option<Answer> {
    let mut cuts = Vec::new();
    let ceiling = if path { usize::MAX } else { limit };
    match solve(q, t, ceiling, path.then_some(&mut cuts))? {
        Answer::Score(d) if d > limit => Some(Answer::Miss),
        Answer::Score(d) if path => replay(q, t, d, cuts).map(Answer::Path),
        result => Some(result),
    }
}

#[cfg(test)]
mod pair_tests;
#[cfg(test)]
mod tests;
