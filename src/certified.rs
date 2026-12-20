//! Speculative certificates for literal, global Myers calls. None means that
//! the original exact search must continue, not that a cutoff was exceeded.
//! No local solver used here can receive a query as large as MIN_LEN.

mod corridor;
mod partition;
#[cfg(test)]
pub(crate) mod tests;
mod witness;

use crate::RunAlignment;

pub(crate) enum Answer {
    Miss,
    Score(usize),
    Path(RunAlignment),
}

impl Answer {
    pub(crate) fn into_score(self) -> Option<usize> {
        match self {
            Self::Score(d) => Some(d),
            Self::Miss => None,
            Self::Path(_) => unreachable!("a score was requested"),
        }
    }
}

pub(crate) const MIN_LEN: usize = 1 << 15;
const LONG: usize = 1 << 16;
const MAX_LEN: usize = 1 << 21;

// These are work estimates, not edit bounds. A narrow feasible script is a
// reason to keep Myers even on a million bytes. Score-only cuts can pay
// for themselves before a full corridor or a trace would.
fn worthwhile(n: usize, m: usize, ceiling: usize, path: bool) -> bool {
    let shorter = n.min(m);
    let longer = n.max(m);
    let gap = longer - shorter;
    if shorter < MIN_LEN
        || longer > MAX_LEN
        || gap > shorter / 12
        || (shorter < LONG && longer >= LONG)
    {
        return false;
    }
    let slack = ceiling.saturating_sub(gap);
    // A narrow script already funds a single-band search. Compact and
    // long indexes have different break-even points, especially on runs.
    slack >= crossover(n, m, path)
}

fn partition_geometry(n: usize, m: usize) -> bool {
    n.min(m) >= LONG && n.max(m) <= partition::MAX_LEN && n.abs_diff(m) <= n.min(m) / witness::SEED
}

fn crossover(n: usize, m: usize, path: bool) -> usize {
    let shorter = n.min(m);
    let base = if path {
        2304
    } else if !path && partition_geometry(n, m) {
        1536
    } else {
        3072
    };
    // Price the preparation in units of an ordinary 64-bit band. On x86
    // vector strips reduce the cost of that band much more than the cost of
    // the index, pilot and refill. No assumed discount on runtime fallback.
    let compact = shorter < LONG;
    let band = if compact { base * 4 / 3 } else { base };
    #[cfg(all(
        feature = "avx512",
        target_arch = "x86_64",
        target_pointer_width = "64"
    ))]
    if std::is_x86_feature_detected!("avx512f") {
        return if compact { band * 2 } else { band * 3 / 2 };
    }
    #[cfg(all(feature = "avx2", target_arch = "x86_64", target_pointer_width = "64"))]
    if std::is_x86_feature_detected!("avx2") && compact {
        return band * 3 / 2;
    }
    band
}

// Expensive ends can hide an almost free interior. Sample seven disjoint
// islands, allowing drift in either direction. This is strictly a choice of
// solver: finding an island proves nothing about a global optimum.
fn sparse_interior(q: &[u8], t: &[u8]) -> bool {
    let mut quiet = 0;
    for j in 1..8 {
        let i = j * q.len() / 8;
        let c = j * t.len() / 8;
        let word = &q[i..i + 64];
        if t[c - 128..c + 192].windows(64).any(|w| w == word) {
            quiet += 1;
            if quiet == 3 {
                return true;
            }
        } else {
            // Alternating dense and quiet islands are not a calm middle.
            quiet = 0;
        }
    }
    false
}

// A failed greedy script does not imply a wide optimum. At either end,
// try a bounded anchored Myers sample at the crossover error rate.
// A quiet end is a scheduling signal only: skip speculation, not the DP.
fn quiet_end(q: &[u8], t: &[u8], path: bool) -> Option<bool> {
    const SPAN: usize = 1024;
    let k = (SPAN * crossover(q.len(), t.len(), path)).div_ceil(q.len().min(t.len()));
    let len = SPAN + k;
    Some(
        crate::prefix_distance_at_most(&q[..SPAN], &t[..len], k)
            .ok()?
            .is_some()
            || crate::suffix_distance_at_most(&q[q.len() - SPAN..], &t[t.len() - len..], k)
                .ok()?
                .is_some(),
    )
}

#[inline]
pub(crate) fn attempt(
    q: &[u8],
    t: &[u8],
    limit: usize,
    script: Option<usize>,
    path: bool,
) -> Option<Answer> {
    let upper = script.unwrap_or(q.len().max(t.len()));
    if !worthwhile(q.len(), t.len(), upper.min(limit), path) {
        return None;
    }
    let n = q.len().min(t.len());
    let gap = q.len().abs_diff(t.len());
    let width = crossover(q.len(), t.len(), path);
    // A mandatory gap is already paid for. A cheap anchored sample
    // can keep scores on a narrow pass even when the gap exceeds the
    // crossover. Keep the original admission for recovering a path.
    if script.is_none() && (!path || gap < width || n <= 32 * width) && quiet_end(q, t, path)? {
        return None;
    }
    if n <= 32 * width && sparse_interior(q, t) {
        return None;
    }
    solve(q, t, limit, upper, path)
}

#[inline(never)]
fn solve(q: &[u8], t: &[u8], limit: usize, upper: usize, path: bool) -> Option<Answer> {
    if partition::repetitive(q) {
        return None;
    }
    // In a score search a feasible script already bounds the optimum.
    // A path retains the original scan and cut choices.
    let ceiling = if path { limit } else { limit.min(upper) };
    if let Some(hit) = pieces(q, t, ceiling, path) {
        debug_assert!(ceiling == limit || !matches!(hit, Answer::Miss));
        return Some(hit);
    }
    // Below the usual corridor threshold, pay for only one speculative
    // proof. A failed partition still has the ordinary Myers fallback.
    let (n, m) = (q.len(), t.len());
    let slack = upper.min(limit).saturating_sub(n.abs_diff(m));
    if !path && partition_geometry(n, m) && slack < 2 * crossover(n, m, path) {
        return None;
    }
    region(q, t, limit, path, upper)
}

fn pieces(q: &[u8], t: &[u8], limit: usize, path: bool) -> Option<Answer> {
    if !partition_geometry(q.len(), t.len()) {
        return None;
    }
    count!(partition_attempts: 1);
    #[cfg(edlib_counters)]
    let before = crate::counters::snapshot().words;
    let hit = measure!(partition_ns, partition::attempt(q, t, limit, path));
    if hit.is_some() {
        count!(partition_hits: 1);
    } else {
        #[cfg(edlib_counters)]
        crate::counters::record(|c| c.declined_words += c.words - before);
    }
    hit
}

// The caller already considered partitioning while its search was live.
// A committed restart may try one corridor. Never retry it on a hint miss.
pub(crate) fn restart(q: &[u8], t: &[u8], k: usize, path: bool) -> Option<Answer> {
    let n = q.len().min(t.len());
    let m = q.len().max(t.len());
    if n < 16 * 1024 || m > MAX_LEN || k.saturating_sub(m - n) < 2048 || (n < LONG && m >= LONG) {
        return None;
    }
    region(q, t, k, path, m)
}

fn region(q: &[u8], t: &[u8], limit: usize, path: bool, upper: usize) -> Option<Answer> {
    count!(corridor_attempts: 1);
    #[cfg(edlib_counters)]
    let before = crate::counters::snapshot().words;
    let result = corridor::attempt(q, t, limit, path, upper);
    #[cfg(edlib_counters)]
    crate::counters::record(|c| {
        if result.is_some() {
            c.corridor_hits += 1;
        } else {
            c.declined_words += c.words - before;
            c.cert_fallbacks += 1;
        }
    });
    result
}
