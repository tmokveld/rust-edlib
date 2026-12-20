//! Myers passes with a single word of state per column.

use crate::kernel::{advance_single, horizontal};

pub(super) const WIDTH: usize = u64::BITS as usize;
pub(super) const BAND: usize = WIDTH - 8; // Minimum stride of eight for hints and traces.
pub(super) const SCORE_BAND: usize = WIDTH - 1; // A score tile can advance just one row.

struct Column {
    positive: u64,
    negative: u64,
}

impl Column {
    const INITIAL: Self = Self {
        positive: u64::MAX,
        negative: 0,
    };

    #[inline]
    fn advance(&mut self, eq: u64) -> (u64, u64) {
        count!(columns: 1, words: 1);
        let xv = eq | self.negative;
        let (ph, mh) = horizontal(eq, self.positive, self.negative);
        // The top boundary advances by insertion. Complementing Ph before
        // shifting encodes that positive low bit without an extra OR.
        let not_ph = !ph << 1;
        self.positive = (mh << 1) | (not_ph & !xv);
        self.negative = xv & !not_ph;
        (ph, mh)
    }

    #[inline]
    fn value(&self, top: usize, rows: usize) -> usize {
        let used = u64::MAX.checked_shr((WIDTH - rows) as u32).unwrap_or(0);
        top + (self.positive & used).count_ones() as usize
            - (self.negative & used).count_ones() as usize
    }
}

#[inline]
fn masks(query: &[u8]) -> [u64; 256] {
    count!(profiles: 1, attempts: 1);
    let mut masks = [0u64; 256];
    // A run of equal bytes would otherwise serialize eight read/modify/writes
    // to the same mask. Mixed groups still use ordinary byte indexing.
    let mut chunks = query.chunks_exact(8);
    let mut base = 0;
    for chunk in chunks.by_ref() {
        let bytes: &[u8; 8] = chunk.try_into().unwrap();
        if *bytes == [bytes[0]; 8] {
            masks[bytes[0] as usize] |= 0xff << base;
        } else {
            for (i, &byte) in bytes.iter().enumerate() {
                masks[byte as usize] |= 1 << (base + i);
            }
        }
        base += 8;
    }
    for (i, &byte) in chunks.remainder().iter().enumerate() {
        masks[byte as usize] |= 1 << (base + i);
    }
    masks
}

/// Stop at the first one-edit hit for literal continuation. Only placement
/// needs to remember an earlier best end if the final score exceeds one.
pub(super) fn infix<const LOCATE: bool>(
    query: &[u8],
    target: &[u8],
    k: usize,
) -> Option<(usize, usize)> {
    debug_assert!((2..=WIDTH).contains(&query.len()) && k > 0);
    let masks = masks(query);
    let high = 1 << (query.len() - 1);
    let (mut pv, mut mv, mut score) = (u64::MAX, 0, query.len() as isize);
    let mut best = score;
    let mut end = 0;
    for (c, &byte) in target.iter().enumerate() {
        count!(columns: 1, words: 1);
        advance_single::<true>(masks[byte as usize], high, &mut pv, &mut mv, &mut score);
        if score <= 1 {
            return Some((score as usize, c + 1));
        }
        if LOCATE && score < best {
            end = c + 1;
        }
        best = best.min(score);
    }
    (best as usize <= k).then_some((best as usize, end))
}

/// Every global path crosses the middle target column at some query row i.
/// Minimize prefix(i) + suffix(rows-i). The two half-column recurrences
/// are independent, cutting the serial dependency through the target in half.
pub(super) fn short(query: &[u8], target: &[u8]) -> usize {
    debug_assert!(!query.is_empty() && query.len() <= WIDTH && query.len() <= target.len());
    if let [byte] = query {
        return target.len() - usize::from(target.contains(byte));
    }
    let masks = masks(query);
    let rows = query.len();
    // On tiny targets, joining two columns costs more than advancing one.
    if target.len() <= 12 {
        let mut column = Column::INITIAL;
        for &byte in target {
            column.advance(masks[byte as usize]);
        }
        return column.value(target.len(), rows);
    }
    let (prefix, suffix) = target.split_at(target.len() / 2);
    let reverse = |bits: u64| bits.reverse_bits() >> (WIDTH - rows);
    let (mut left, mut right) = (Column::INITIAL, Column::INITIAL);
    let mut back = suffix.iter().rev();
    for (&a, &b) in prefix.iter().zip(back.by_ref()) {
        left.advance(masks[a as usize]);
        right.advance(reverse(masks[b as usize]));
    }
    if let Some(&b) = back.next() {
        right.advance(reverse(masks[b as usize]));
    }

    let cost = |i| left.value(prefix.len(), i) + right.value(suffix.len(), rows - i);
    let gap = target.len() - rows;
    let slack = (cost(rows / 2) - gap) / 2;
    // The midpoint split supplies a feasible script. Length gaps alone
    // exclude rows outside this interval from improving it.
    let lo = prefix.len().saturating_sub(gap + slack);
    let hi = rows.min(prefix.len() + slack);
    let mut score = cost(lo);
    let mut best = score;
    let (mut lp, mut lm) = (left.positive >> lo, left.negative >> lo);
    let (mut rp, mut rm) = (reverse(right.positive) >> lo, reverse(right.negative) >> lo);
    for _ in lo..hi {
        // Moving the split down adds a left row and removes a right row.
        score = score + ((lp & 1) + (rm & 1)) as usize - ((lm & 1) + (rp & 1)) as usize;
        best = best.min(score);
        (lp, lm, rp, rm) = (lp >> 1, lm >> 1, rp >> 1, rm >> 1);
    }
    best
}

/// Unlike the split pass, this tracks the last row so a tight miss can stop
/// early. The remaining columns can lower that row's score by at most one each.
pub(super) fn short_at_most(query: &[u8], target: &[u8], k: usize) -> Option<usize> {
    debug_assert!(k < target.len());
    let masks = masks(query);
    let mut col = Column::INITIAL;
    let high = 1 << (query.len() - 1);
    let mut lower = query.len() as isize - target.len() as isize;
    for &byte in target {
        let (ph, mh) = col.advance(masks[byte as usize]);
        lower += 1 + isize::from(ph & high != 0) - isize::from(mh & high != 0);
        if lower > k as isize {
            return None;
        }
    }
    Some(lower as usize)
}

/// A moving window of 64 query rows suffices for all paths of cost <= k:
/// on diagonal z = j-i any path needs at least |z| + |gap-z| edits to pass
/// through it and still reach the endpoint. Above k the window only supplies
/// an upper bound, so do not return that value as a score.
pub(super) fn sliding(query: &[u8], target: &[u8], k: usize) -> Option<usize> {
    scan(query, target, k, |_, _, _| {})
}

fn scan(
    query: &[u8],
    target: &[u8],
    k: usize,
    mut record: impl FnMut(u64, u64, usize),
) -> Option<usize> {
    debug_assert!(query.len() > WIDTH && query.len() <= target.len());
    let gap = target.len() - query.len();
    debug_assert!(gap <= k && (1..=SCORE_BAND).contains(&k));
    let mut masks = masks(&query[..WIDTH]);
    let mut col = Column::INITIAL;
    // Finish each tile when the lowest viable diagonal reaches its bottom
    // row. After the slide, its top boundary is above every viable row of
    // the next column. No path costing <= k needs the discarded rows.
    // At the tile end the highest viable row is at least WIDTH-span
    // rows below its old top. Preserve the usual eight-row stride
    // through BAND and allow smaller positive shifts up to price 63.
    let span = BAND.max(k);
    let below = (span - gap) / 2;
    let step = WIDTH - span;
    let (mut base, mut start, mut top) = (0, 0, 0);
    loop {
        let remaining = query.len() - base;
        let end = if remaining == WIDTH {
            target.len()
        } else {
            base + WIDTH - below
        };
        let rotation = (base % WIDTH) as u32;
        for &byte in &target[start..end] {
            let (ph, _) = col.advance(masks[byte as usize].rotate_right(rotation));
            record(col.positive, ph, base);
        }
        top += end - start;
        if remaining == WIDTH {
            let score = col.value(top, WIDTH);
            return (score <= k).then_some(score);
        }
        // At row r the two remaining suffixes have equal length. Any
        // other row i must still pay |i-r| edits, and the column score can
        // decrease by at most that much between r and i.
        let r = WIDTH - below - gap;
        if col.value(top, r) > k {
            return None;
        }
        let shift = step.min(remaining - WIDTH);
        top = col.value(top, shift);
        // Carry the overlapping rows forward; initialize new bottom rows by
        // deletion from the old bottom. Mask slots wrap in absolute query order.
        col.positive = !(!col.positive >> shift);
        col.negative >>= shift;
        let mut bit = 1u64.rotate_left(rotation);
        for (&old, &new) in query[base..base + shift]
            .iter()
            .zip(&query[base + WIDTH..base + WIDTH + shift])
        {
            masks[old as usize] &= !bit;
            masks[new as usize] |= bit;
            bit = bit.rotate_left(1);
        }
        base += shift;
        start = end;
    }
}

/// Positive vertical and horizontal signs say which unit predecessors
/// attain the optimum. The origin moves with the exact same sliding strip
/// as the distance pass. Only literal, known-score partitions use this.
pub(crate) fn replay(
    a: &[u8],
    b: &[u8],
    d: usize,
    trace: &mut crate::kernel::Trace,
    out: &mut Vec<crate::Run>,
) -> Result<(), crate::AlignError> {
    use crate::EditOperation::*;
    use crate::kernel::Block;
    use crate::path::Output;
    let (q, t, vertical, horizontal) = if a.len() <= b.len() {
        (a, b, Insert, Delete)
    } else {
        (b, a, Delete, Insert)
    };
    let blocks = trace.sliding_blocks(t.len())?;
    count!(trace_bytes: t.len() * size_of::<Block>());
    #[cfg(edlib_counters)]
    let _phase = crate::counters::Phase::Replay.start();
    let score = scan(q, t, d, |p, m, base| {
        blocks.push(Block {
            p,
            m,
            score: base as isize,
        })
    });
    debug_assert_eq!(score, Some(d));
    let (first, tail) = out.begin_leaf();
    let (mut i, mut j, mut left) = (q.len(), t.len(), d);
    while i != 0 && j != 0 {
        // Cancelling a shared suffix preserves the distance. Its predecessor
        // still has a complete path within d, hence remains inside the strip.
        let matches = crate::aligner::global::common_end::<true>(&q[..i], &t[..j]);
        if matches != 0 {
            out.append_run(first, Match, matches)?;
            i -= matches;
            j -= matches;
            if i == 0 || j == 0 {
                break;
            }
        }
        let x = blocks[j - 1];
        let bit = 1u64 << (i - 1 - x.score as usize);
        let op = if x.p & bit != 0 {
            i -= 1;
            vertical
        } else if x.m & bit != 0 {
            j -= 1;
            horizontal
        } else {
            i -= 1;
            j -= 1;
            Mismatch
        };
        left -= 1;
        out.append_step(first, op)?;
    }
    debug_assert_eq!(i + j, left);
    out.append_run(first, vertical, i)?;
    out.append_run(first, horizontal, j)?;
    out.finish_leaf(first, tail)
}
