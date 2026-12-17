//! x86 kernel selection and global strip management. Infix uses the
//! portable column driver with a vectorized update, not strip pruning.

use super::{
    Band, Block, Deltas, Profile, Recording, Sequence, Trace, TraceCapacity, advance_words,
};
use std::ops::Range;

// The driver and both backends must agree on the number of row pointers
// and the number of horizontal carries that can be live at once.
pub(super) const STRIP: usize = 32;

// Full-group column transposes and AVX-512 gather/scatter strides both
// address Block as three consecutive 64-bit fields.
const _: () = {
    assert!(size_of::<Block>() == 24);
    assert!(std::mem::offset_of!(Block, p) == 0);
    assert!(std::mem::offset_of!(Block, m) == 8);
    assert!(std::mem::offset_of!(Block, score) == 16);
};

pub(super) enum Output<'a> {
    ScoreUntil(usize),
    Trace(&'a mut Trace),
}

pub(super) enum Kernel {
    #[cfg(feature = "avx512")]
    Avx512(super::avx512::Kernel),
    #[cfg(feature = "avx2")]
    Avx2(super::avx2::Kernel),
}

// Only the driver can construct this view. The pointers borrow the profile
// for the duration of the call; each starts a complete active row. Recording
// strips have one dense block column per row, in chronological order.
pub(super) struct Strip<'a, const RECORD: bool> {
    blocks: &'a mut [Block],
    rows: &'a [*const u64],
    saved: &'a mut [Block],
}

impl<'a, const RECORD: bool> Strip<'a, RECORD> {
    pub(super) fn into_parts(self) -> (&'a mut [Block], &'a [*const u64], &'a mut [Block]) {
        (self.blocks, self.rows, self.saved)
    }
}

impl Trace {
    // The leaf has already reserved the entire pass. Fill that storage in
    // place instead of allocating, transposing and copying a temporary tile.
    fn strip(&mut self, active: Range<usize>, columns: usize) -> &mut [Block] {
        let words = active.len();
        let start = self.blocks.len();
        let end = start + words * columns;
        debug_assert!(end <= self.blocks.capacity());
        debug_assert!(self.columns.len() + columns <= self.columns.capacity());
        count!(trace_bytes: columns * (words * size_of::<Block>() + size_of::<(usize, Range<usize>)>()));
        self.blocks.resize(end, Block::new(0));
        self.columns.extend(
            (start..end)
                .step_by(words)
                .map(|i| (active.start, i..i + words)),
        );
        &mut self.blocks[start..]
    }
}

// Row zero (unknown symbols) cannot generate a minus carry except in the
// final padded word, which has no successor. Other rows qualify if every
// word has a match below bit 63.
fn local_carries(profile: &Profile) -> bool {
    *profile.dense.get_or_init(|| {
        profile.words[profile.blocks..]
            .iter()
            .all(|&eq| eq << 1 != 0)
    })
}

impl Kernel {
    // Planning and execution must agree, including when an unbounded first
    // trace spends its rounding slack. A split processes only `stop` columns.
    pub(super) fn select(profile: &Profile, stop: usize, _k: usize, _trace: bool) -> Option<Self> {
        if profile.blocks < 2 || stop < 16 {
            return None;
        }
        // With equal lengths k=193 still has the same two diagonal limits
        // as 192. At 194 a second YMM group is common. For full traces keep
        // the crossover on a word edge (the planner can spend rounding
        // slack), and avoid ZMM scatters for small recorded leaves.
        #[cfg(feature = "avx512")]
        let wide = super::avx512::Kernel::detect();
        #[cfg(feature = "avx2")]
        if stop >= 96
            && let Some(kernel) = super::avx2::Kernel::detect()
        {
            #[cfg(feature = "avx512")]
            {
                let prefer_zmm = if _trace {
                    _k > 3 * 64 && profile.blocks > 24
                } else {
                    _k > 3 * 64 + 1 && profile.blocks > 4
                };
                if prefer_zmm && let Some(wide) = wide {
                    return Some(Self::Avx512(wide));
                }
            }
            // Moderately wide sparse bands still amortize propagation on
            // EPYC. Reserve paired u128 for genuinely wide sparse passes.
            if _k <= 64 * 64 || profile.blocks <= 65 || local_carries(profile) {
                return Some(Self::Avx2(kernel));
            }
        }
        #[cfg(feature = "avx512")]
        return wide.map(Self::Avx512);
        #[cfg(not(feature = "avx512"))]
        None
    }

    // Free starts require a decision after every column, not a rectangle.
    // Detect both kernels once: a single search can shrink below two ZMM
    // groups, use YMMs, then grow back. Only full words enter the transpose.
    pub(super) fn infix(
        profile: &Profile,
        stop: usize,
    ) -> Option<impl FnMut(&mut [Block], &[u64], &mut Deltas) -> isize> {
        if stop < 64 || profile.len < 8 * 64 {
            return None;
        }
        #[cfg(feature = "avx512")]
        let wide = (profile.len >= 16 * 64)
            .then(super::avx512::Kernel::detect)
            .flatten();
        #[cfg(not(feature = "avx512"))]
        let wide = None::<()>;
        #[cfg(feature = "avx2")]
        let narrow = super::avx2::Kernel::detect();
        #[cfg(not(feature = "avx2"))]
        let narrow = None::<()>;
        if wide.is_none() && narrow.is_none() {
            return None;
        }
        let local = local_carries(profile);
        #[cfg(any(feature = "avx2-audit", feature = "avx512-audit"))]
        let mut logged = [false; 2];
        Some(
            move |blocks: &mut [Block], row: &[u64], carry: &mut Deltas| {
                let (score, _zmm) = match (&wide, &narrow) {
                    #[cfg(feature = "avx512")]
                    (Some(cpu), _) if blocks.len() >= 16 => {
                        (cpu.column(blocks, row, carry, local), true)
                    }
                    #[cfg(feature = "avx2")]
                    (_, Some(cpu)) if blocks.len() >= 8 => {
                        (cpu.column(blocks, row, carry, local), false)
                    }
                    _ => return advance_words(blocks, row, carry),
                };
                #[cfg(any(feature = "avx2-audit", feature = "avx512-audit"))]
                if !std::mem::replace(&mut logged[usize::from(_zmm)], true) {
                    let backend = if _zmm { "avx512f" } else { "avx2" };
                    eprintln!(
                        "rust-edlib: executed {backend} infix words={} local={local}",
                        blocks.len()
                    );
                }
                score
            },
        )
    }

    #[inline]
    fn advance<const RECORD: bool>(&self, strip: Strip<'_, RECORD>, local: bool) {
        match self {
            #[cfg(feature = "avx512")]
            Self::Avx512(kernel) => kernel.advance(strip, local),
            #[cfg(feature = "avx2")]
            Self::Avx2(kernel) => kernel.advance(strip, local),
        }
    }

    pub(super) fn trace_capacity(&self, profile: &Profile, k: usize) -> TraceCapacity {
        // AVX-512 covers k diagonals plus a full strip and a predecessor.
        // AVX2 shortens strips at the word edge to fit the portable budget.
        let extent = match self {
            #[cfg(feature = "avx512")]
            Self::Avx512(_) => k + STRIP + 65,
            #[cfg(feature = "avx2")]
            Self::Avx2(..) => k + 64,
        };
        TraceCapacity {
            words: profile.blocks.min(extent.div_ceil(64)),
            strip_slack: Some(extent.wrapping_neg() % 64),
        }
    }

    /// Return the active word range or, on a miss, the number of target
    /// columns processed so the next score pass can estimate its band.
    ///
    /// Pass the profile by shared reference directly. With it nested inside
    /// ColumnPass, rustc 1.89 reloads the profile base, stride and length for
    /// every row instead of hoisting them out of the strip loop.
    pub(super) fn run<R: Recording>(
        &self,
        profile: &Profile,
        target: Sequence<'_>,
        bound: usize,
        stop: usize,
        blocks: &mut Vec<Block>,
        mut recording: R,
    ) -> Result<Range<usize>, usize> {
        let (m, n) = (profile.len, target.len());
        // Diagonals are query rows minus target columns. At the origin an
        // alignment through z needs at least |z| + |finish - z| edits.
        let finish = m as isize - n as isize;
        let k = bound.min(m.max(n));
        let left = finish - k as isize;
        let right = finish + k as isize;
        let mut low = left / 2; // left <= 0: round the lower edge up
        let mut high = right / 2;
        blocks.resize(profile.blocks, Block::new(0));
        let mut previous_end = 0;
        let mut active = 0..0;
        #[cfg(feature = "avx2")]
        let max_words = self.trace_capacity(profile, k).words;
        let local_carries = local_carries(profile);
        let mut start = 0;
        while start < stop {
            let output = recording.strip(stop);
            let mut width = STRIP.min(stop - start);
            if let Output::ScoreUntil(end) = output {
                width = width.min(end - start);
            }
            // At column start+1 the first possible row is start+1+low.
            // Its diagonal predecessor belongs to the previous column.
            // Within this strip the row above the first word can only be
            // extended by deletions. Keep the original AVX-512 rounding.
            let first = match self {
                #[cfg(feature = "avx512")]
                Self::Avx512(_) => (start as isize + low - 1).max(0) as usize / 64,
                #[cfg(feature = "avx2")]
                Self::Avx2(..) => {
                    let first = (start as isize + low).max(0) as usize / 64;
                    // With high-low <= k, at least one column fits in
                    // 1+ceil(k/64) words. Stop before the bottom spills into
                    // another word, unless the query itself ends first.
                    if first + max_words < profile.blocks {
                        let last = ((first + max_words) * 64) as isize - high;
                        width = width.min(last as usize - start);
                    }
                    first
                }
            };
            let end =
                (((start + width) as isize + high).clamp(0, m as isize) as usize).div_ceil(64);
            if first >= end {
                return Err(start);
            }
            active = first..end;
            // If the bottom grows again after a cut, its old slots are stale.
            // Seed them by extending a feasible path down the previous column.
            if previous_end < end {
                let mut bottom = if previous_end == 0 {
                    0
                } else {
                    blocks[previous_end - 1].score
                };
                for block in &mut blocks[previous_end..end] {
                    bottom += 64;
                    *block = Block::new(bottom);
                }
            }
            previous_end = end;
            let band = &mut blocks[active.clone()];
            count!(columns: width, words: width * band.len());
            let mut rows = [std::ptr::null(); STRIP];
            for (j, row) in rows[..width].iter_mut().enumerate() {
                *row = profile.row(target.at(start + j))[active.clone()].as_ptr();
            }
            let rows = &rows[..width];
            match output {
                Output::Trace(trace) => self.advance(
                    Strip::<true> {
                        blocks: band,
                        rows,
                        saved: trace.strip(active.clone(), width),
                    },
                    local_carries,
                ),
                Output::ScoreUntil(_) => {
                    self.advance(
                        Strip::<false> {
                            blocks: band,
                            rows,
                            saved: &mut [],
                        },
                        local_carries,
                    );
                    recording.column(start + width, || Band {
                        first,
                        blocks: band,
                    });
                }
            }
            #[cfg(any(feature = "avx512-audit", feature = "avx2-audit"))]
            if start == 0 {
                let backend = match self {
                    #[cfg(feature = "avx512")]
                    Self::Avx512(_) => "avx512f",
                    #[cfg(feature = "avx2")]
                    Self::Avx2(..) => "avx2",
                };
                eprintln!(
                    "rust-edlib: executed {backend} {} m={m} n={n} stop={stop} k={k} local={local_carries}",
                    R::ROLE
                );
            }
            start += width;
            // Every real cell in a word is within 63 of its bottom score.
            // Row zero can still be viable through column k.
            if start > k && band.iter().all(|b| b.score > k as isize + 63) {
                return Err(start);
            }
            if start < stop {
                // A path crossing this cut on diagonal x at cost s, then
                // visiting z, pays at least s + |z-x| + |finish-z|. Thus
                // left + (x+s) <= 2z <= right + (x-s). Across a column
                // scores change by at most one per row: both x+s and x-s
                // are nondecreasing. Only the two boundary scores are needed.
                let head = band[0];
                let top = head.score - head.p.count_ones() as isize + head.m.count_ones() as isize;
                let x_top = (first * 64) as isize - start as isize;
                let x_bottom = (end * 64) as isize - start as isize;
                // The padded bottom of a partial word only loosens the bound.
                low = low.max((left + (x_top + top) + 1) >> 1);
                high = high.min((right + (x_bottom - band[band.len() - 1].score)) >> 1);
                if finish < low || high < finish {
                    return Err(start);
                }
            }
        }
        Ok(active)
    }
}

#[cfg(test)]
pub(super) fn assert_states(actual: &[Block], expected: &[Block]) {
    assert_eq!(actual.len(), expected.len());
    for (i, (a, b)) in actual.iter().zip(expected).enumerate() {
        assert_eq!((a.p, a.m, a.score), (b.p, b.m, b.score), "word {i}");
    }
}

#[cfg(test)]
impl Kernel {
    // Check every recorded column and the final state of both store modes
    // against one-word Myers, through the same CPU token as production.
    pub(super) fn compare(&self, initial: &[Block], masks: &[Vec<u64>], local: bool) {
        assert!(masks.len() <= STRIP);
        let mut scalar = initial.to_vec();
        let mut expected = Vec::with_capacity(initial.len() * masks.len());
        let mut column = initial.to_vec();
        for row in masks {
            assert_eq!(row.len(), initial.len());
            let mut carry = super::Deltas::ANCHORED;
            for (block, &eq) in scalar.iter_mut().zip(row) {
                carry = block.advance(eq, carry, 63);
            }
            let mut incoming = Deltas::ANCHORED;
            let bottom = match self {
                #[cfg(feature = "avx2")]
                Self::Avx2(cpu) => cpu.column(&mut column, row, &mut incoming, local),
                #[cfg(feature = "avx512")]
                Self::Avx512(cpu) => cpu.column(&mut column, row, &mut incoming, local),
            };
            assert_states(&column, &scalar);
            assert_eq!((incoming.p, incoming.m), (carry.p, carry.m));
            assert_eq!(bottom, scalar.last().unwrap().score);
            expected.extend_from_slice(&scalar);
        }

        let rows: Vec<_> = masks.iter().map(|row| row.as_ptr()).collect();
        let mut blocks = initial.to_vec();
        let mut recorded = vec![Block::new(0); expected.len()];
        self.advance(
            Strip::<true> {
                blocks: &mut blocks,
                rows: &rows,
                saved: &mut recorded,
            },
            local,
        );
        assert_states(&recorded, &expected);
        assert_states(&blocks, &scalar);
        blocks.copy_from_slice(initial);
        self.advance(
            Strip::<false> {
                blocks: &mut blocks,
                rows: &rows,
                saved: &mut [],
            },
            local,
        );
        assert_states(&blocks, &scalar);
    }
}
