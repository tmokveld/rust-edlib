use super::{
    Band, Block, Deltas, Profile, Sequence, advance_words, checkpoint_width, global_recording,
};
use crate::aligner::{AlignError, EditOperation as Op};
use crate::path::Output;

#[derive(Clone, Copy)]
struct Site {
    first: usize,
    start: usize,
}

pub(crate) struct History {
    step: usize,
    sites: Vec<Site>,
    saved: Vec<Block>,
    allowance: usize,
}

#[derive(Clone, Copy)]
struct Left<'a> {
    column: usize,
    band: Band<'a>,
}
impl Left<'_> {
    // Only actual saved values (or the two axes) can certify a crossing.
    fn cost(self, row: usize) -> Option<usize> {
        if self.column == 0 || row == 0 {
            return Some(row.max(self.column));
        }
        self.band.value(row)?.try_into().ok()
    }
}

impl History {
    pub(crate) fn plan(profile: &Profile, n: usize, k: usize, bytes: usize) -> Option<Self> {
        let words = checkpoint_width(profile, n, k);
        for step in [128, 256, 512, 1024] {
            let count = (n - 1) / step;
            let records = count.checked_mul(size_of::<Site>())?;
            let history = count.checked_mul(words)?;
            let min_tile = (step + 1) * (step / 64 + 3);
            if records > bytes
                || history.checked_add(min_tile)? > (bytes - records) / size_of::<Block>()
            {
                continue;
            }
            let sites = super::buffer::<Site>(count).ok()?;
            let saved = super::buffer::<Block>(history).ok()?;
            let allowance =
                bytes.checked_sub(sites.capacity() * size_of::<Site>())? / size_of::<Block>();
            if saved.capacity().checked_add(min_tile)? > allowance {
                return None;
            }
            return Some(Self {
                step,
                sites,
                saved,
                allowance,
            });
        }
        None
    }

    pub(crate) fn score(
        &mut self,
        profile: &Profile,
        target: Sequence<'_>,
        k: usize,
        blocks: &mut Vec<Block>,
    ) -> Option<usize> {
        let n = target.len();
        let end = global_recording(profile, target, k, n, blocks, self.step, |j, band| {
            if j >= n {
                return usize::MAX;
            }
            if band.blocks.len() > self.saved.capacity() - self.saved.len()
                || self.sites.len() == self.sites.capacity()
            {
                return usize::MAX;
            }
            self.sites.push(Site {
                first: band.first,
                start: self.saved.len(),
            });
            self.saved.extend_from_slice(band.blocks);
            count!(checkpoint_writes: 1, checkpoint_write_bytes: size_of_val(band.blocks));
            j + self.step
        })?;
        end.distance(profile.len, k)
    }

    pub(crate) fn recover<O: Output>(
        self,
        profile: &Profile,
        q: &[u8],
        t: &[u8],
        d: usize,
        output: &mut O,
    ) -> Result<bool, AlignError> {
        if self.sites.len() != (t.len() - 1) / self.step {
            return Ok(false);
        }
        #[cfg(edlib_counters)]
        let _phase = crate::counters::Phase::Replay.start();
        let room = self.allowance - self.saved.capacity();
        let mut tile = Vec::new();
        let (first, tail) = output.begin_leaf();
        let (mut row, mut col, mut g) = (q.len(), t.len(), d);
        let mut end = self.saved.len();
        while col > 0 {
            let index = (col - 1) / self.step;
            let left = if index == 0 {
                Left {
                    column: 0,
                    band: Band {
                        first: 0,
                        blocks: &[],
                    },
                }
            } else {
                let site = self.sites[index - 1];
                let blocks = &self.saved[site.start..end];
                count!(checkpoints: 1, checkpoint_bytes: size_of_val(blocks));
                end = site.start;
                Left {
                    column: index * self.step,
                    band: Band {
                        first: site.first,
                        blocks,
                    },
                }
            };
            let text = &t[left.column..col];
            // A zero-cost crossing needs no DP. Both its bytes and the
            // compatible prefix value are required, just as for a paid tile.
            if let Some(r) = row.checked_sub(text.len())
                && q[r..row] == *text
                && left.cost(r) == Some(g)
            {
                output.append_run(first, Op::Match, text.len())?;
                row = r;
                col = left.column;
                continue;
            }
            // The upper edge is rounded out to a complete word. DP restricted
            // to this rectangle may overcharge a path entering from above.
            let mut words = text.len().div_ceil(64) + 2;
            let bottom = row.div_ceil(64);
            let top = loop {
                let top = bottom.saturating_sub(words).max(left.band.first);
                if top >= bottom || (bottom - top) * (text.len() + 1) > room {
                    return Ok(false);
                }
                if refill(profile, text, left, top, bottom, row, g, &mut tile, room) {
                    break top;
                }
                if top == left.band.first {
                    return Ok(false);
                }
                words *= 2;
            };
            let width = bottom - top;
            let mut x = text.len();
            let boundary = top * 64;
            let value = |r: usize, c: usize| -> isize {
                let pos = r - boundary;
                if pos == 0 {
                    let b = tile[c * width];
                    b.value(0) - (b.p & 1) as isize + (b.m & 1) as isize
                } else {
                    tile[c * width + (pos - 1) / 64].value((pos - 1) % 64)
                }
            };
            while x > 0 {
                // With unit differences a matching diagonal is a minimum.
                // Batch consecutive literal matches into one backward run.
                let start = x;
                while x != 0 && row > boundary && q[row - 1] == text[x - 1] {
                    row -= 1;
                    x -= 1;
                }
                if x != start {
                    output.append_run(first, Op::Match, start - x)?;
                }
                if x == 0 {
                    break;
                }
                let Some(next) = g.checked_sub(1) else {
                    return Ok(false);
                };
                let op = if row > boundary && value(row - 1, x) == next as isize {
                    row -= 1;
                    Op::Insert
                } else if value(row, x - 1) == next as isize {
                    x -= 1;
                    Op::Delete
                } else if row > boundary && value(row - 1, x - 1) == next as isize {
                    row -= 1;
                    x -= 1;
                    Op::Mismatch
                } else {
                    return Ok(false);
                };
                output.append_step(first, op)?;
                g = next;
            }
            // Rows beyond the recorded band were initialized by vertical
            // gaps. Account for those gaps before consulting a saved row.
            if index != 0 {
                let last = (left.band.first + left.band.blocks.len()) * 64;
                if row > last {
                    let Some(next) = g.checked_sub(row - last) else {
                        return Ok(false);
                    };
                    output.append_run(first, Op::Insert, row - last)?;
                    g = next;
                    row = last;
                }
            }
            if left.cost(row) != Some(g) {
                return Ok(false);
            }
            col = left.column;
        }
        if g != row {
            return Ok(false);
        }
        output.append_run(first, Op::Insert, row)?;
        output.finish_leaf(first, tail)?;
        Ok(true)
    }
}

// Column zero is the saved boundary, extended down by admissible vertical
// edges. Every new top-row value is the old one plus one (a deletion).
#[allow(clippy::too_many_arguments)]
fn refill(
    profile: &Profile,
    text: &[u8],
    left: Left<'_>,
    top: usize,
    bottom: usize,
    row: usize,
    g: usize,
    tile: &mut Vec<Block>,
    room: usize,
) -> bool {
    let width = bottom - top;
    let len = (text.len() + 1) * width;
    tile.clear();
    if tile.try_reserve_exact(len).is_err() || tile.capacity() > room {
        return false;
    }
    let skip = top - left.band.first;
    let saved = left.band.blocks;
    if skip < saved.len() {
        tile.extend_from_slice(&saved[skip..saved.len().min(skip + width)]);
    }
    if tile.is_empty() && left.column != 0 && skip > saved.len() {
        return false;
    }
    let mut score = if let Some(b) = tile.last().or_else(|| saved.last()) {
        b.score
    } else {
        (top * 64) as isize
    };
    while tile.len() < width {
        score += 64;
        tile.push(Block::new(score));
    }
    count!(
        columns: text.len(), words: width * text.len(),
        trace_bytes: len * size_of::<Block>(),
    );
    for &symbol in text {
        let start = tile.len();
        tile.extend_from_within(start - width..start);
        let mut carry = Deltas::ANCHORED;
        advance_words(
            &mut tile[start..],
            &profile.row(symbol)[top..bottom],
            &mut carry,
        );
    }
    tile.last().unwrap().value((row - 1) % 64) == g as isize
}
