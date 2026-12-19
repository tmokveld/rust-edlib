//! Score-only anchored Myers search.

use crate::AlignError;
use crate::kernel::{Block, Deltas, Profile, Sequence, Workspace, advance_semi};
use crate::search::{Budget, initial_slack};

/// The caller has trimmed the shared pinned end and cropped the free end.
/// The first remaining bytes differ, so at least one edit is mandatory.
pub(crate) fn distance<const REVERSE: bool>(
    query: &[u8],
    target: &[u8],
    budget: Budget,
    work: &mut impl Workspace,
) -> Result<Option<usize>, AlignError> {
    let m = query.len();
    let gap = budget.lower;
    let lower = gap.max(1);
    let limit = budget.ceiling();
    debug_assert!(lower <= limit && limit <= m);
    if lower == m {
        return Ok(Some(m));
    }
    if m <= 64 {
        return Ok(short::<REVERSE, 1>(query, target, lower, limit));
    }
    if m <= 128 {
        return Ok(short::<REVERSE, 2>(query, target, lower, limit));
    }

    // Even an inactive edge reconstructed via deletions costs at most row +
    // column. Leave room for a whole word in the signed pruning expressions.
    m.checked_add(target.len())
        .and_then(|sum| sum.checked_add(64))
        .filter(|&sum| sum <= isize::MAX as usize)
        .ok_or(AlignError::InputTooLong)?;
    let seq = if REVERSE {
        Sequence::reversed(query)
    } else {
        Sequence::new(query)
    };
    let profile = work.profile::<false>(seq, &[])?;
    work.run(profile, |p, blocks| {
        search::<REVERSE>(p, target, budget, blocks)
    })
}

fn search<const REVERSE: bool>(
    profile: &Profile,
    target: &[u8],
    budget: Budget,
    blocks: &mut Vec<Block>,
) -> Option<usize> {
    let m = profile.len;
    let gap = budget.lower;
    let lower = gap.max(1);
    let limit = budget.ceiling();
    // Only use the empty flank as an incumbent when it is within the cutoff.
    let empty = (limit == m).then_some(m);
    let upper = limit.min(m - 1);
    let mut bound = if limit < m {
        limit
    } else {
        (gap + initial_slack(gap, target.len()))
            .max(lower)
            .min(upper)
    };
    loop {
        let reach = match banded::<REVERSE>(profile, target, lower, bound, blocks) {
            Pass::Hit(score) => return Some(score),
            Pass::Miss(_) if bound == upper => return empty,
            Pass::Miss(reach) => reach,
        };
        // The failed pass's query extent predicts a useful budget, not a
        // lower bound. Start again from the pinned end at the new budget.
        let forecast = bound.saturating_mul(m) / reach;
        let grown = bound + (bound - gap);
        bound = grown.max(forecast.min(bound.saturating_mul(16))).min(upper);
    }
}

#[inline]
fn bytes<const REVERSE: bool>(slice: &[u8]) -> impl Iterator<Item = u8> + '_ {
    let mut iter = slice.iter().copied();
    std::iter::from_fn(move || {
        if REVERSE {
            iter.next_back()
        } else {
            iter.next()
        }
    })
}

fn short<const REVERSE: bool, const WORDS: usize>(
    query: &[u8],
    target: &[u8],
    lower: usize,
    limit: usize,
) -> Option<usize> {
    count!(profiles: 1, attempts: 1);
    let mut row = [[0u64; WORDS]; 256];
    for (i, symbol) in bytes::<REVERSE>(query).enumerate() {
        row[symbol as usize][i / 64] |= 1 << (i % 64);
    }
    let m = query.len();
    let mut best = m.min(limit + 1); // No hit yet if the empty flank exceeds the cutoff.
    let mut blocks = [Block::new(0); WORDS];
    blocks[WORDS - 1].score = m as isize;
    for (c, symbol) in bytes::<REVERSE>(target).enumerate() {
        if c + 1 >= m + best {
            break; // The length gap alone rules out a strict improvement.
        }
        count!(columns: 1, words: WORDS);
        // Only the final score matters. Full words propagate their high
        // bit into the next word without maintaining a dynamic band.
        let mut carry = Deltas::ANCHORED;
        for (i, block) in blocks.iter_mut().enumerate() {
            let high = if i + 1 == WORDS { (m - 1) % 64 } else { 63 };
            carry = block.advance(row[symbol as usize][i], carry, high);
        }
        let score = blocks[WORDS - 1].score as usize;
        best = best.min(score);
        // Each remaining column can reduce the last-row score by at most one.
        if best == lower || score >= best + (target.len() - c - 1) {
            break;
        }
    }
    (best <= limit).then_some(best)
}

enum Pass {
    Hit(usize),
    // Query extent of the last nonempty band, not a reachable endpoint.
    Miss(usize),
}

fn banded<const REVERSE: bool>(
    profile: &Profile,
    target: &[u8],
    lower: usize,
    bound: usize,
    blocks: &mut Vec<Block>,
) -> Pass {
    count!(attempts: 1);
    let m = profile.len;
    let count = profile.blocks;
    let last = count - 1;
    let mut first = 0;
    let mut k = bound as isize;
    let mut found = false;
    blocks.clear();
    blocks.extend(
        (1..=count.min((bound + 1).div_ceil(64))).map(|b| Block::new((b * 64).min(m) as isize)),
    );
    for (c, symbol) in bytes::<REVERSE>(target).enumerate() {
        if c >= m + k as usize {
            break; // Prefix length c + 1 exceeds m + k.
        }
        let mut end = advance_semi(profile, symbol, blocks, first, k, Deltas::ANCHORED);
        // A crossing at row r needs D(r) + m - r - remaining <= k.
        // Moving up can reduce D by at most one per row. A strict miss
        // at the bottom therefore rules out the entire word. Rounding a
        // partial last row up only weakens the bound.
        let edge = k + (target.len() - c - 1) as isize - m as isize;
        while first < end && blocks[first].score > (edge + ((first + 1) * 64) as isize).min(k + 63)
        {
            first += 1;
        }
        // Cheap whole-word pruning allows slack; periodically inspect the
        // vertical deltas to drop an edge word with no viable real cells.
        if c % 2048 == 0 {
            while end > first && blocks[end - 1].all_larger(k, profile.width(end - 1)) {
                end -= 1;
            }
            while first < end && blocks[first].all_larger(k, profile.width(first)) {
                first += 1;
            }
        }
        if first == end {
            break;
        }
        blocks.truncate(end);
        if end == count && blocks[last].score <= k {
            k = blocks[last].score;
            found = true;
            if k as usize == lower {
                break;
            }
        }
    }
    if found {
        Pass::Hit(k as usize)
    } else {
        Pass::Miss((blocks.len() * 64).min(m))
    }
}
