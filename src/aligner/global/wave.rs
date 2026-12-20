//! Literal global scores with a small budget above the length difference.
//! A wider trial starts over. Only proved prices survive a discarded frontier.
//!
//! A miss through k proves a lower bound k+1. Completing the endpoint
//! diagonal by substitutions gives a feasible upper bound. Use both to
//! schedule the next trial or the ordinary Myers search.

use super::common_end;
use crate::word;

#[cfg(test)]
mod tests;

const STACK_SLACK: usize = 192;
const MAX_SLACK: usize = 2048;

/// Both endpoints are inclusive. An upper bound always describes an actual
/// script, even when the caller asked about a smaller cutoff.
#[derive(Clone, Copy, Debug)]
pub(super) struct Bounds {
    pub lower: usize,
    pub upper: usize,
}

// Work on a pair whose matching ends have been trimmed and whose dimensions
// have passed check_lengths. The first and last bytes therefore disagree.
pub(super) fn search(q: &[u8], t: &[u8], cap: usize) -> Option<Bounds> {
    let len = q.len();
    let gap = t.len() - len;
    let slack = cap - gap;
    if len < 512 || gap > len / 8 {
        return None;
    }
    // About half k^2 states in a balanced cone, versus O(len * k / 64)
    // word updates in Myers. With a long displacement, charge the width
    // above the known gap separately: at most (gap + width) * (width + 1).
    let sparse = len / 64;
    let skew = gap > sparse / 2 && gap > 96;
    // At this width a full displaced cone costs roughly as many scalar
    // reaches as a single pruned Myers pass costs word updates. Prefer
    // vector strips when this request can reach the ceiling in one pass.
    if skew && slack <= STACK_SLACK && slack > len / 128 && crate::kernel::x86_strips_available() {
        return None;
    }
    let limit = if skew {
        STACK_SLACK
    } else {
        sparse.min(MAX_SLACK)
    };
    let first = if slack <= 16 || (cap <= sparse && cap <= STACK_SLACK && cap > word::BAND) {
        slack
    } else if len < 4096 {
        return None;
    } else if skew || cap <= word::BAND {
        8
    } else {
        // Stay below the initial Myers slack. An early failure on dense
        // data then leaves its original retry schedule intact.
        (sparse / 2).min(63).min(slack)
    };
    let k = gap + first;
    let mut before = trial(q, t, k, cap)?;
    if before.lower == before.upper || k == cap {
        return Some(before);
    }

    // A failed layer leaves equal tails on the endpoint diagonal. Use the
    // observed progress only to decide whether another probe is worthwhile.
    let done = len - (before.upper - k);
    let mut stop = cap.min(before.upper) - gap;
    if skew {
        // Only scan when neither a stack trial nor the first two
        // ordinary bands cover the current ceiling. A successful split
        // either fits on the stack or supplies a narrow Myers bound.
        let seed = crate::search::initial_slack(gap, len);
        if stop > limit.max(2 * seed)
            && let Some(cost) = super::single_gap_bound(q, t, 2 * seed)
        {
            debug_assert!((before.lower..cap).contains(&cost));
            before.upper = cost;
            stop = cost - gap;
            if cost == before.lower || stop > limit + 1 {
                return Some(before);
            }
            // At cost = gap + limit + 1 a miss through the stack
            // limit proves that the one-gap script itself is optimal.
            stop = stop.min(limit);
        }
    }
    if stop > limit && gap == 0 && len >= 16384 {
        // Clusters can spoil progress estimates. A diagonal walk can still
        // give a cheap complete budget even when its score isn't optimal.
        if let Some(d) = mismatches(q, t, limit) {
            stop = d;
        }
    }
    // A restrictive but loose cap can buy a much wider Myers band than
    // unbounded widening would start with. If the unpadded extrapolation
    // fits on the stack (8 * len / done <= 192), allow the safety margin
    // to stop at its edge. Charge at most len/64 reaches per layer and
    // require a cap at least four times the trial depth to account for
    // four Myers words sharing a vector strip. This is a cost estimate.
    let wide_band = skew
        && stop > limit
        && cap < t.len()
        && gap + limit <= cap / 4
        && limit < sparse
        && done >= len.div_ceil(STACK_SLACK / 8);
    let next = if stop <= limit && (cap > word::BAND || done >= len / 8) {
        stop
    } else if done >= len / 24 {
        let estimate = len.saturating_mul(first + first / 2) / done;
        // A long mandatory gap makes a failed full-width trial costly.
        // Keep the original Myers route if even the forecast exceeds it.
        if estimate > limit && !wide_band {
            return Some(before);
        }
        // Leave headroom for nonuniform progress near the stack limit.
        if skew && estimate >= 2 * limit / 3 {
            limit.min(stop)
        } else {
            (2 * first).max(estimate).min(limit).min(stop)
        }
    } else {
        return Some(before);
    };
    if next <= first {
        return Some(before);
    }
    // Estimate the work of the next displaced cone whether its width
    // comes from a feasible script, a cutoff or an extrapolated reach.
    // A short pilot followed by frequent matches can make even a tight
    // miss expensive. Compare gap × width reaches to gap × len/64 words.
    // Allow one eighth as many reaches for long extensions. On x86,
    // four or more independent word updates can share a strip.
    // On a binary alphabet the pilot can match about one query byte
    // per skipped target byte without finding a sustained alignment.
    // Require progress past that estimate with the same half-width
    // margin as the extrapolation above. This affects scheduling only.
    if skew && done < (len / 16).max(gap + gap / 2) && next > sparse / 8 {
        let words = if crate::kernel::x86_strips_available() {
            sparse / 4
        } else {
            sparse
        };
        if (next > words && !wide_band) || frequent_matches(q) {
            return Some(before);
        }
    }
    let Some(after) = trial(q, t, gap + next, cap) else {
        return Some(before);
    };
    Some(Bounds {
        lower: after.lower,
        upper: before.upper.min(after.upper),
    })
}

// Estimate the chance of a match away from the main diagonal. A burst
// in the target can hide an otherwise repetitive alphabet. Compare pairs
// from the source alone, at two offsets to include alternating bytes.
// Sample across the core so a short repeat cannot hide a sparse tail.
// This changes only which complete search consumes the price bound.
fn frequent_matches(q: &[u8]) -> bool {
    let mut repeats = 0;
    let stride = q.len() / 8;
    for i in 0..8 {
        let start = i * stride + stride / 2;
        let mut local = 0;
        for window in q[start..start + 10].windows(3) {
            local += usize::from(window[0] == window[1]);
            local += usize::from(window[0] == window[2]);
        }
        // One homogeneous block cannot settle a mixed sample.
        repeats += local.min(8);
    }
    repeats >= 16
}

fn mismatches(q: &[u8], t: &[u8], limit: usize) -> Option<usize> {
    let mut cost = 0;
    let mut i = 0;
    while i < q.len() {
        if q[i] == t[i] {
            i += common_end::<false>(&q[i..], &t[i..]);
            if i == q.len() {
                break;
            }
        }
        cost += 1;
        if cost > limit {
            return None;
        }
        i += 1;
    }
    Some(cost)
}

fn trial(q: &[u8], t: &[u8], k: usize, _cap: usize) -> Option<Bounds> {
    let slack = k - (t.len() - q.len());
    debug_assert!(slack <= MAX_SLACK);
    let mut small = [0; STACK_SLACK + 3];
    let mut heap;
    let f = if slack <= STACK_SLACK {
        &mut small[..slack + 3]
    } else {
        // Failure to reserve a speculative frontier leaves Myers available.
        heap = crate::kernel::buffer(slack + 3).ok()?;
        heap.resize(slack + 3, 0);
        heap.as_mut_slice()
    };
    // Short, frequent matches benefit from decoding eight bytes at a time.
    // A sparse alphabet usually needs only the first byte.
    let packed = q.len() >= 65 && k >= 32 && (0..64).filter(|&i| q[i] == t[i + 1]).count() >= 8;
    count!(wave_attempts: 1);
    #[cfg(edlib_counters)]
    let start = std::time::Instant::now();
    let bounds = if packed {
        fill::<true>(q, t, k, f)
    } else {
        fill::<false>(q, t, k, f)
    };
    #[cfg(edlib_counters)]
    {
        let elapsed = start.elapsed().as_nanos() as u64;
        count!(wave_ns: elapsed);
        if k < _cap && bounds.lower != bounds.upper {
            count!(declined_wave_ns: elapsed);
        }
    }
    Some(bounds)
}

// At price d use z = i - j + d for the cell (i,j). The prefix needs
// |z-d| edits, the suffix at least |z-d+gap|. These intersect on at most
// k-gap+1 diagonals. Position zero denotes absence, otherwise store i+1.
// The dimension check allows q.len()+2*t.len()+128. A reach consumes at
// most q.len() matched query bytes plus d charged edits, so i+d, 2*d
// and k+gap fit. Every z>d requires i>=z-d, hence j never wraps.
fn fill<const PACKED: bool>(q: &[u8], t: &[u8], k: usize, f: &mut [usize]) -> Bounds {
    let gap = t.len() - q.len();
    let slack = k - gap;
    debug_assert!(k <= t.len() && f.len() >= slack + 3);
    debug_assert_ne!(q.first(), t.first());
    f[2] = 1;
    for d in 1..=k {
        let lo = (2 * d).saturating_sub(k + gap);
        let hi = (2 * d).min(slack);
        #[cfg(edlib_counters)]
        crate::counters::record(|work| {
            let width = (hi + 1 - lo) as u64;
            work.wave_layers += 1;
            work.wave_cells += width;
            work.max_wave_width = work.max_wave_width.max(width);
        });
        // Descending order preserves all three previous-layer reaches.
        // Deleting or substituting advances i. Inserting preserves i.
        for z in (lo..hi + 1).rev() {
            let i = f[z].max(f[z + 1]).max(f[z + 2].saturating_sub(1));
            let j = i + d - z;
            f[z + 2] = i + 1 + extend::<PACKED>(q, t, i, j);
        }
        // Prefix distance is nondecreasing along each diagonal. A virtual
        // reach beyond the sink also certifies the last real vertex.
        if d >= gap && f[d - gap + 2] > q.len() {
            return Bounds { lower: d, upper: d };
        }
    }
    // No solution through k. The remaining equal-length tails at the
    // endpoint diagonal can always be zipped at one edit per position.
    let rest = q.len() + 1 - f[slack + 2];
    Bounds {
        lower: k + 1,
        upper: k + rest,
    }
}

#[inline(always)]
fn extend<const PACKED: bool>(q: &[u8], t: &[u8], i: usize, j: usize) -> usize {
    if i >= q.len() || j >= t.len() {
        return 0;
    }
    if PACKED && i + 8 <= q.len() && j + 8 <= t.len() {
        let a = u64::from_le_bytes(q[i..i + 8].try_into().unwrap());
        let b = u64::from_le_bytes(t[j..j + 8].try_into().unwrap());
        let n = ((a ^ b).trailing_zeros() / 8) as usize;
        if n < 8 {
            return n;
        }
        return 8 + common_end::<false>(&q[i + 8..], &t[j + 8..]);
    }
    if q[i] == t[j] {
        1 + common_end::<false>(&q[i + 1..], &t[j + 1..])
    } else {
        0
    }
}
