use crate::aligner::{AlignError, EqualityPair, inclusive_end};
use std::ops::{ControlFlow, Range};

pub(crate) mod tiles;

#[cfg(all(
    any(feature = "avx2", feature = "avx512"),
    target_arch = "x86_64",
    target_pointer_width = "64"
))]
mod strips;

#[cfg(all(feature = "avx2", target_arch = "x86_64", target_pointer_width = "64"))]
#[allow(unsafe_code)]
mod avx2;

#[cfg(all(
    feature = "avx512",
    target_arch = "x86_64",
    target_pointer_width = "64"
))]
#[allow(unsafe_code)]
mod avx512;

#[cfg(all(feature = "avx2", target_arch = "x86_64", target_pointer_width = "64"))]
pub(crate) use avx2::signs as signs256;
#[cfg(all(
    feature = "avx512",
    target_arch = "x86_64",
    target_pointer_width = "64"
))]
pub(crate) use avx512::signs as signs512;

// The interleaved LD3/ST3 kernel uses little-endian lane order. On
// big-endian AArch64 the portable recurrence preserves word order.
#[cfg(all(
    feature = "neon",
    target_arch = "aarch64",
    target_feature = "neon",
    target_endian = "little",
    target_pointer_width = "64"
))]
#[allow(unsafe_code)]
mod neon;

// Scheduling hint before a profile exists. The pass still chooses its
// kernel through the regular geometry and feature checks.
pub(crate) fn x86_strips_available() -> bool {
    #[cfg(all(feature = "avx2", target_arch = "x86_64", target_pointer_width = "64"))]
    if avx2::Kernel::detect().is_some() {
        return true;
    }
    #[cfg(all(feature = "avx512", target_arch = "x86_64", target_pointer_width = "64"))]
    if avx512::Kernel::detect().is_some() {
        return true;
    }
    false
}

pub(crate) fn buffer<T>(len: usize) -> Result<Vec<T>, AlignError> {
    let mut storage = Vec::new();
    storage
        .try_reserve_exact(len)
        .map_err(|_| AlignError::InputTooLong)?;
    Ok(storage)
}

// Ordinary searches own one profile and frontier. Only a series of local
// problems retains their allocations, never masks, dimensions or a band.
pub(crate) struct Fresh;

#[derive(Default)]
pub(crate) struct Scratch {
    words: Vec<u64>,
    // The second frontier stays empty unless replay has to split a piece.
    bands: [Vec<Block>; 2],
    #[cfg(test)]
    pub(crate) fail_growth: bool,
}

pub(crate) trait Workspace {
    fn reusable(&mut self) -> Option<&mut Scratch>;

    #[inline(always)]
    fn profile<const PAD: bool>(
        &mut self,
        query: Sequence<'_>,
        pairs: &[EqualityPair],
    ) -> Result<Profile, AlignError> {
        let layout = ProfileLayout::new([query], pairs);
        let words = match self.reusable() {
            Some(s) => {
                #[cfg(test)]
                if query.len().div_ceil(64) * layout.rows > s.words.capacity()
                    && std::mem::take(&mut s.fail_growth)
                {
                    return Err(AlignError::InputTooLong);
                }
                std::mem::take(&mut s.words)
            }
            None => Vec::new(),
        };
        Profile::with_layout::<PAD>(query, pairs, layout, words)
    }

    #[inline(always)]
    fn release(&mut self, profile: Profile) {
        if let Some(s) = self.reusable() {
            s.words = profile.words;
        }
    }

    #[inline(always)]
    fn frontier<const REVERSE: bool>(&mut self, count: usize) -> Result<Vec<Block>, AlignError> {
        let mut blocks = match self.reusable() {
            Some(s) => std::mem::take(&mut s.bands[REVERSE as usize]),
            None => Vec::new(),
        };
        blocks.clear();
        blocks
            .try_reserve_exact(count)
            .map_err(|_| AlignError::InputTooLong)?;
        Ok(blocks)
    }

    #[inline(always)]
    fn restore<const REVERSE: bool>(&mut self, blocks: Vec<Block>) {
        if let Some(s) = self.reusable() {
            s.bands[REVERSE as usize] = blocks;
        }
    }

    #[inline(always)]
    fn run<R>(
        &mut self,
        profile: Profile,
        solve: impl FnOnce(&Profile, &mut Vec<Block>) -> R,
    ) -> Result<R, AlignError> {
        let width = if profile.blocks == 1 { 0 } else { profile.blocks };
        let mut blocks = self.frontier::<false>(width)?;
        let answer = solve(&profile, &mut blocks);
        self.release(profile);
        self.restore::<false>(blocks);
        Ok(answer)
    }
}

impl Workspace for Fresh {
    #[inline(always)]
    fn reusable(&mut self) -> Option<&mut Scratch> {
        None
    }
}

impl Workspace for Scratch {
    #[inline(always)]
    fn reusable(&mut self) -> Option<&mut Scratch> {
        Some(self)
    }
}

/// Reversed traversal without copying input bytes.
#[derive(Clone, Copy)]
pub(crate) struct Sequence<'a> {
    bytes: &'a [u8],
    reverse: bool,
}
impl<'a> Sequence<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        Self {
            bytes,
            reverse: false,
        }
    }
    pub fn reversed(bytes: &'a [u8]) -> Self {
        Self {
            bytes,
            reverse: true,
        }
    }
    pub fn len(self) -> usize {
        self.bytes.len()
    }
    #[inline]
    pub fn at(self, i: usize) -> u8 {
        self.bytes[if self.reverse {
            self.bytes.len() - 1 - i
        } else {
            i
        }]
    }
}

/// Only query symbols and equality partners need rows. Unknown target symbols
/// share row zero. No target scan, transformed input, or 256 x m initialization.
pub(crate) struct ProfileLayout {
    pub indices: [u16; 256],
    pub rows: usize,
    pub extend: bool,
    uniform: bool,
}

impl ProfileLayout {
    #[inline(always)]
    pub fn new<'a>(
        queries: impl IntoIterator<Item = Sequence<'a>>,
        pairs: &[EqualityPair],
    ) -> Self {
        Self::try_new(queries, pairs, |_| true).unwrap()
    }

    // Row count only increases. Stop considering an alternate orientation
    // as soon as its masks cannot beat the current one.
    #[inline(always)]
    fn try_new<'a>(
        queries: impl IntoIterator<Item = Sequence<'a>>,
        pairs: &[EqualityPair],
        fits: impl Fn(usize) -> bool,
    ) -> Option<Self> {
        let mut indices = [0u16; 256];
        let mut rows = 1;
        let add = |id: &mut u16, rows: &mut usize| {
            if *id == 0 {
                *id = *rows as u16;
                *rows += 1;
                if !fits(*rows) {
                    return None;
                }
            }
            Some(())
        };
        // Row IDs are independent of traversal direction. Indexed traversal
        // measured faster than slice iteration on arm64 with rustc 1.89.
        for query in queries {
            for i in 0..query.len() {
                add(&mut indices[query.bytes[i] as usize], &mut rows)?;
            }
        }
        // Only original IDs can introduce a partner. In particular, adding
        // B for A=B must not admit C through a subsequent B=C.
        let original = 1..rows as u16;
        let mut extend = false;
        for pair in pairs {
            let (a, b) = (pair.first as usize, pair.second as usize);
            let partner = if original.contains(&indices[a]) {
                b
            } else if original.contains(&indices[b]) {
                a
            } else {
                continue;
            };
            extend = true;
            add(&mut indices[partner], &mut rows)?;
        }
        Some(Self {
            indices,
            rows,
            extend,
            uniform: original.len() == 1,
        })
    }
}

// Kept out of the common path so ordinary equality needs no large table.
// Read the original bytes, never an already-extended row: OR-ing extended
// rows would accidentally make equalities transitive.
pub(crate) fn extra_matches<'a>(
    queries: impl IntoIterator<Item = Sequence<'a>>,
    pairs: &[EqualityPair],
    mut set: impl FnMut(usize, usize, usize),
) {
    // In a small equality list every byte has at most seven partners.
    // Pack them after a sentinel byte so zero is an ordinary partner.
    // This avoids scanning four bitmap words per position for e.g. DNA.
    if pairs.len() < 8 {
        let mut partners = [1u64; 256];
        for pair in pairs {
            let (a, b) = (pair.first as usize, pair.second as usize);
            if a != b {
                partners[a] = (partners[a] << 8) | b as u64;
                partners[b] = (partners[b] << 8) | a as u64;
            }
        }
        for (index, query) in queries.into_iter().enumerate() {
            for i in 0..query.len() {
                let mut list = partners[query.at(i) as usize];
                while list != 1 {
                    set(index, i, list as u8 as usize);
                    list >>= 8;
                }
            }
        }
        return;
    }
    let mut neighbors = [[0u64; 4]; 256];
    for pair in pairs {
        let (a, b) = (pair.first as usize, pair.second as usize);
        neighbors[a][b / 64] |= 1 << (b % 64);
        neighbors[b][a / 64] |= 1 << (a % 64);
    }
    for (index, query) in queries.into_iter().enumerate() {
        for i in 0..query.len() {
            for (group, &bits) in neighbors[query.at(i) as usize].iter().enumerate() {
                let mut bits = bits;
                while bits != 0 {
                    let symbol = group * 64 + bits.trailing_zeros() as usize;
                    set(index, i, symbol);
                    bits &= bits - 1;
                }
            }
        }
    }
}

pub(crate) struct Profile {
    pub len: usize,
    pub blocks: usize,
    // Row IDs need nine bits, irrespective of query length. A compact index
    // avoids moving/clearing 2 KiB per call; resolve its word offset once per
    // target column, outside the block loop.
    indices: [u16; 256],
    words: Vec<u64>,
    // Immutable after construction. Cache the native kernel's carry test
    // across planning, retries and repeated searches, without a heap object.
    #[cfg(all(
        target_pointer_width = "64",
        any(
            all(target_arch = "x86_64", any(feature = "avx2", feature = "avx512")),
            all(
                feature = "neon",
                target_arch = "aarch64",
                target_feature = "neon",
                target_endian = "little"
            )
        )
    ))]
    dense: std::sync::OnceLock<bool>,
}

impl Profile {
    #[inline(always)]
    pub fn new(query: Sequence<'_>, pairs: &[EqualityPair]) -> Result<Self, AlignError> {
        Fresh.profile::<true>(query, pairs)
    }

    // Symmetric global scoring can profile either input. Compare masks plus
    // scratch before allocating either, keeping the shorter side on ties.
    pub fn global_pair<'a>(
        short: Sequence<'a>,
        long: Sequence<'a>,
        pairs: &[EqualityPair],
    ) -> Result<(Self, Sequence<'a>), AlignError> {
        fn storage(seq: Sequence<'_>, rows: usize) -> usize {
            let blocks = seq.len().div_ceil(64);
            let masks = (blocks * size_of::<u64>()).saturating_mul(rows);
            if masks > isize::MAX as usize {
                return usize::MAX;
            }
            let scratch = if blocks == 1 {
                0
            } else {
                blocks * size_of::<Block>()
            };
            masks + scratch
        }

        let layout = ProfileLayout::new([short], pairs);
        let bytes = storage(short, layout.rows);
        // Every nonempty profile has at least the unknown row and one
        // symbol. Do not build a second index if even that is too large.
        let (query, target, layout) = if storage(long, 2) < bytes
            && let Some(other) =
                ProfileLayout::try_new([long], pairs, |rows| storage(long, rows) < bytes)
        {
            (long, short, other)
        } else {
            (short, long, layout)
        };
        let profile = Self::with_layout::<true>(query, pairs, layout, Vec::new())?;
        Ok((profile, target))
    }

    // Keep construction in the caller: out-of-line Result returns copied the
    // profile index twice in short alignments.
    #[inline(always)]
    fn with_layout<const WILDCARDS: bool>(
        query: Sequence<'_>,
        pairs: &[EqualityPair],
        layout: ProfileLayout,
        mut words: Vec<u64>,
    ) -> Result<Self, AlignError> {
        count!(profiles: 1);
        let blocks = query.len().div_ceil(64);
        let ProfileLayout {
            indices,
            rows,
            extend,
            uniform,
        } = layout;
        let size = blocks.checked_mul(rows).ok_or(AlignError::InputTooLong)?;
        words.clear();
        words
            .try_reserve_exact(size)
            .map_err(|_| AlignError::InputTooLong)?;
        let used = query.len() % 64;
        if uniform {
            // The sole symbol and its direct partners match every real
            // position. Only the unknown row is empty, even in reverse.
            words.resize(blocks, 0);
            words.resize(size, u64::MAX);
            if !WILDCARDS && used != 0 {
                // Anchored profiles have no extra equality partners.
                words[size - 1] = (1 << used) - 1;
            }
        } else {
            words.resize(size, 0);
            // Small row IDs fit in register bit planes. Scatter otherwise.
            match rows {
                3..=4 => Self::planes::<2>(&mut words, &indices, blocks, rows, query),
                5..=8 => Self::planes::<3>(&mut words, &indices, blocks, rows, query),
                _ => {
                    for i in 0..query.len() {
                        words[indices[query.at(i) as usize] as usize * blocks + i / 64] |=
                            1u64 << (i % 64);
                    }
                }
            }
            if extend {
                Self::add_equalities(&mut words, &indices, blocks, query, pairs);
            }
        }
        // A suffix of wildcard padding cannot influence any real query row.
        if WILDCARDS && used != 0 {
            let padding = u64::MAX << used;
            for row in words.chunks_exact_mut(blocks) {
                row[blocks - 1] |= padding;
            }
        }
        Ok(Self {
            len: query.len(),
            blocks,
            indices,
            words,
            #[cfg(all(
                target_pointer_width = "64",
                any(
                    all(target_arch = "x86_64", any(feature = "avx2", feature = "avx512")),
                    all(
                        feature = "neon",
                        target_arch = "aarch64",
                        target_feature = "neon",
                        target_endian = "little"
                    )
                )
            ))]
            dense: std::sync::OnceLock::new(),
        })
    }

    /// Bit-sliced construction for row IDs of at most `P` bits. Plane `j`
    /// collects bit `j` of every position's row ID in one 64-position block;
    /// a row's word is the intersection of planes (or complements) matching
    /// its ID. Every row ID is nonzero, so positions past the query end, whose
    /// planes are zero, never enter a row. Exactly the scatter loop's words.
    #[inline(always)]
    fn planes<const P: usize>(
        words: &mut [u64],
        indices: &[u16; 256],
        blocks: usize,
        rows: usize,
        query: Sequence<'_>,
    ) {
        for b in 0..blocks {
            let start = b * 64;
            let mut plane = [0u64; P];
            for i in start..query.len().min(start + 64) {
                let id = u64::from(indices[query.at(i) as usize]);
                for (j, word) in plane.iter_mut().enumerate() {
                    *word |= ((id >> j) & 1) << (i - start);
                }
            }
            for row in 1..rows {
                let mut mask = u64::MAX;
                for (j, &word) in plane.iter().enumerate() {
                    mask &= if (row >> j) & 1 != 0 { word } else { !word };
                }
                words[row * blocks + b] = mask;
            }
        }
    }

    fn add_equalities(
        words: &mut [u64],
        indices: &[u16; 256],
        blocks: usize,
        query: Sequence<'_>,
        pairs: &[EqualityPair],
    ) {
        extra_matches([query], pairs, |_, i, symbol| {
            words[indices[symbol] as usize * blocks + i / 64] |= 1 << (i % 64);
        });
    }

    /// Score passes and full leaves keep a single word in registers.
    pub fn scratch(&self) -> Result<Vec<Block>, AlignError> {
        buffer(if self.blocks == 1 { 0 } else { self.blocks })
    }

    #[inline]
    pub(super) fn row(&self, symbol: u8) -> &[u64] {
        let offset = self.indices[symbol as usize] as usize * self.blocks;
        &self.words[offset..offset + self.blocks]
    }

    #[inline]
    pub(super) fn matches(&self, index: usize, symbol: u8) -> bool {
        self.row(symbol)[index / 64] & (1 << (index % 64)) != 0
    }

    #[inline]
    pub fn width(&self, block: usize) -> usize {
        if block < self.len / 64 {
            64
        } else {
            self.len % 64
        }
    }
}

#[cfg_attr(
    all(
        target_pointer_width = "64",
        any(
            all(target_arch = "x86_64", any(feature = "avx2", feature = "avx512")),
            all(
                feature = "neon",
                target_arch = "aarch64",
                target_feature = "neon",
                target_endian = "little"
            )
        )
    ),
    repr(C)
)]
#[derive(Clone, Copy, Debug)]
pub(crate) struct Block {
    pub p: u64,
    pub m: u64,
    pub score: isize,
}

impl Block {
    pub(crate) fn new(score: isize) -> Self {
        Self {
            p: u64::MAX,
            m: 0,
            score,
        }
    }

    #[inline]
    pub(crate) fn advance(&mut self, eq: u64, carry: Deltas, high: usize) -> Deltas {
        let xv = eq | self.m;
        let (ph, mh) = horizontal(eq | carry.m, self.p, self.m);
        let next = Deltas {
            p: (ph >> high) & 1,
            m: (mh >> high) & 1,
        };
        let ph = (ph << 1) | carry.p;
        self.p = (mh << 1) | carry.m | !(xv | ph);
        self.m = ph & xv;
        self.score += next.value();
        next
    }

    /// Vertical differences encode D[r,c]-D[r-1,c]. Bits above the requested
    /// row must be subtracted from the bottom score; popcount avoids 64 steps.
    #[inline]
    pub fn value(self, row: usize) -> isize {
        let mask = if row == 63 { 0 } else { u64::MAX << (row + 1) };
        self.score - (self.p & mask).count_ones() as isize + (self.m & mask).count_ones() as isize
    }
    pub(crate) fn all_larger(self, k: isize, width: usize) -> bool {
        let mut value = self.score;
        for i in (0..width).rev() {
            if value <= k {
                return false;
            }
            value -= ((self.p >> i) & 1) as isize;
            value += ((self.m >> i) & 1) as isize;
        }
        true
    }
}

/// Split +/- horizontal carries avoid decoding/re-encoding between words.
/// AArch64 can load and store the pair together on every column. Keep it
/// within one page even when the caller's stack placement varies.
#[cfg_attr(target_arch = "aarch64", repr(align(16)))]
#[derive(Clone, Copy)]
pub(crate) struct Deltas {
    p: u64,
    m: u64,
}

impl Deltas {
    // D[0,c] = c when the leading target end is not free.
    pub(crate) const ANCHORED: Self = Self { p: 1, m: 0 };

    #[inline]
    fn value(self) -> isize {
        self.p as isize - self.m as isize
    }
}

/// Myers' horizontal deltas without materializing `Xh = (sum ^ pv) | eq`,
/// where `sum = (eq & pv) + pv`. Exact bitwise identities give
/// `Xh | pv = sum | eq | pv` and `pv & Xh = pv & (eq | !sum)`, removing the
/// XOR and one OR from the loop-carried dependency chain. Returns `(Ph, Mh)`.
#[inline(always)]
pub(super) fn horizontal(eq: u64, pv: u64, mv: u64) -> (u64, u64) {
    // Overflow is the discarded carry beyond this word, not a Rust overflow.
    let sum = (eq & pv).wrapping_add(pv);
    (mv | !(sum | (eq | pv)), pv & (eq | !sum))
}

/// Advance complete 64-row blocks. In Myers' multiword sum `(Eq & Pv) + Pv`,
/// the carry out of one half is exactly its high `Mh` bit. A `u128` addition
/// delivers it directly to the next half; bits 63 and 127 still give the
/// two separate bottom-score deltas needed by pruning and traceback.
#[inline]
fn advance_words(blocks: &mut [Block], row: &[u64], carry: &mut Deltas) -> isize {
    debug_assert_eq!(blocks.len(), row.len());
    let join = |a: u64, b: u64| u128::from(a) | (u128::from(b) << 64);
    let (pairs, tail) = blocks.as_chunks_mut::<2>();
    let (eqs, rest) = row.as_chunks::<2>();
    let mut last = 0;
    for (b, e) in pairs.iter_mut().zip(eqs) {
        let pv = join(b[0].p, b[1].p);
        let mv = join(b[0].m, b[1].m);
        let eq = join(e[0], e[1]);
        let xv = eq | mv;
        let eq = eq | u128::from(carry.m);
        let sum = (eq & pv).wrapping_add(pv);
        let ph = mv | !(sum | (eq | pv));
        let mh = pv & (eq | !sum);
        b[0].score += (ph as u64 >> 63) as isize - (mh as u64 >> 63) as isize;
        let next = Deltas {
            p: (ph >> 127) as u64,
            m: (mh >> 127) as u64,
        };
        b[1].score += next.value();
        last = b[1].score;
        let ph = (ph << 1) | u128::from(carry.p);
        let pv = (mh << 1) | u128::from(carry.m) | !(xv | ph);
        let mv = ph & xv;
        (b[0].p, b[1].p) = (pv as u64, (pv >> 64) as u64);
        (b[0].m, b[1].m) = (mv as u64, (mv >> 64) as u64);
        *carry = next;
    }
    if let ([block], [eq]) = (tail, rest) {
        *carry = block.advance(*eq, *carry, 63);
        last = block.score;
    }
    last
}

#[inline]
pub(crate) fn advance_single<const FREE: bool>(
    eq: u64,
    high: u64,
    pv: &mut u64,
    mv: &mut u64,
    score: &mut isize,
) {
    let xv = eq | *mv;
    let (ph, mh) = horizontal(eq, *pv, *mv);
    *score += isize::from(ph & high != 0) - isize::from(mh & high != 0);
    let ph = (ph << 1) | u64::from(!FREE);
    *pv = (mh << 1) | !(xv | ph);
    *mv = ph & xv;
}

/// A borrowed active column, in absolute block coordinates.
#[derive(Clone, Copy)]
pub(crate) struct Band<'a> {
    pub first: usize,
    pub blocks: &'a [Block],
}

impl Band<'_> {
    pub fn value(self, row: usize) -> Option<isize> {
        let b = (row.checked_sub(1)? / 64).checked_sub(self.first)?;
        self.blocks.get(b).map(|block| block.value((row - 1) % 64))
    }

    pub fn distance(self, row: usize, k: usize) -> Option<usize> {
        self.value(row)
            .filter(|&s| s <= k as isize)
            .map(|s| s as usize)
    }
}

/// Saved active blocks. A complete one-word trace has implicit column
/// addresses: column j (1-based) is block zero at offset j - 1.
#[derive(Default)]
pub(crate) struct Trace {
    blocks: Vec<Block>,
    columns: Vec<(usize, Range<usize>)>,
}

impl Trace {
    #[cfg(test)]
    pub(crate) fn block_capacity(&self) -> usize {
        self.blocks.capacity()
    }

    pub fn leaf(blocks: usize, columns: usize) -> Result<Self, AlignError> {
        if blocks == 1 {
            Ok(Self {
                blocks: buffer(columns)?,
                columns: Vec::new(),
            })
        } else {
            Self::new(blocks, columns)
        }
    }

    // Reuse one implicit-column leaf. The sliding representation has two
    // positive-step masks and a row origin instead of a bottom score.
    pub(crate) fn sliding_blocks(&mut self, columns: usize) -> Result<&mut Vec<Block>, AlignError> {
        self.reset_leaf(1, columns)?;
        Ok(&mut self.blocks)
    }

    pub fn reset_leaf(&mut self, blocks: usize, columns: usize) -> Result<(), AlignError> {
        // Reuse a previous leaf only if both arrays fit. Otherwise release
        // both before allocating, so two different shapes can't combine
        // their high-water marks and exceed the trace budget.
        if blocks.saturating_mul(columns) <= self.blocks.capacity()
            && (blocks == 1 || self.columns.capacity() >= columns)
        {
            self.clear();
        } else {
            *self = Self::default();
            *self = Self::leaf(blocks, columns)?;
        }
        Ok(())
    }

    pub fn new(max_blocks: usize, columns: usize) -> Result<Self, AlignError> {
        let count = max_blocks
            .checked_mul(columns)
            .ok_or(AlignError::InputTooLong)?;
        Ok(Self {
            blocks: buffer(count)?,
            columns: buffer(columns)?,
        })
    }

    pub fn clear(&mut self) {
        self.blocks.clear();
        self.columns.clear();
    }

    #[inline]
    fn column(&self, col: usize) -> (usize, Range<usize>) {
        if self.columns.is_empty() {
            (0, col - 1..col)
        } else {
            self.columns[col - 1].clone()
        }
    }

    /// Scores at a positive row and the row above it in one saved column.
    /// Within a block, decode once and obtain the neighbor from its delta.
    pub fn scores(&self, row: usize, col: usize) -> (Option<isize>, Option<isize>) {
        if col == 0 {
            return (Some(row as isize), Some(row as isize - 1));
        }
        let (first, range) = self.column(col);
        let block = |b: usize| {
            (first..first + range.len())
                .contains(&b)
                .then(|| &self.blocks[range.start + b - first])
        };
        let b = (row - 1) / 64;
        let bit = (row - 1) % 64;
        let current = block(b);
        let value = current.map(|block| block.value(bit));
        let above = if row == 1 {
            Some(col as isize)
        } else if bit == 0 {
            // The previous block can be absent even when the current one is
            // retained, or present when the current one is absent.
            block(b - 1).map(|block| block.score)
        } else {
            current.map(|block| {
                value.unwrap() - ((block.p >> bit) & 1) as isize + ((block.m >> bit) & 1) as isize
            })
        };
        (value, above)
    }

    /// On a retained traceback cell, a positive vertical delta means the cell
    /// above costs one less. Avoid decoding that score with two popcounts.
    pub fn can_insert(&self, row: usize, col: usize) -> bool {
        let (first, range) = self.column(col);
        let local = (row - 1) / 64 - first;
        // At a block boundary the predecessor may have been pruned. Row zero
        // is the implicit matrix boundary and is always available.
        if row > 1 && row % 64 == 1 && local == 0 {
            return false;
        }
        self.blocks[range.start + local].p & (1 << ((row - 1) % 64)) != 0
    }

    fn push(&mut self, band: Band<'_>) {
        count!(trace_bytes: size_of_val(band.blocks) + size_of::<(usize, Range<usize>)>());
        let start = self.blocks.len();
        debug_assert!(start + band.blocks.len() <= self.blocks.capacity());
        self.blocks.extend_from_slice(band.blocks);
        self.columns.push((band.first, start..self.blocks.len()));
    }
}

/// No band decisions are needed: every column of a successful one-word
/// trace retains exactly block zero. Return the exact last real row.
pub(crate) fn trace_single(profile: &Profile, target: Sequence<'_>, trace: &mut Trace) -> isize {
    count!(
        attempts: 1, columns: target.len(), words: target.len(),
        trace_bytes: target.len() * size_of::<Block>(),
    );
    debug_assert_eq!(profile.blocks, 1);
    let mut block = Block::new(64);
    for c in 0..target.len() {
        block.advance(profile.row(target.at(c))[0], Deltas::ANCHORED, 63);
        trace.blocks.push(block);
    }
    block.value(profile.len - 1)
}

pub(crate) fn distance_global(
    profile: &Profile,
    target: Sequence<'_>,
    k: usize,
    blocks: &mut Vec<Block>,
) -> Option<usize> {
    distance_trial(profile, target, k, blocks, &mut 0)
}

/// A failed multiword pass can also report how many columns it
/// traversed. Zero means no forecast is available, not a distance bound.
pub(crate) fn distance_trial(
    profile: &Profile,
    target: Sequence<'_>,
    k: usize,
    blocks: &mut Vec<Block>,
    reached: &mut usize,
) -> Option<usize> {
    if profile.len.abs_diff(target.len()) > k {
        return None;
    }

    if profile.len <= 64 {
        count!(attempts: 1);
        let (mut pv, mut mv, mut score) = (u64::MAX, 0, profile.len as isize);
        let high = 1 << (profile.len - 1);
        for c in 0..target.len() {
            count!(columns: 1, words: 1);
            advance_single::<false>(
                profile.row(target.at(c))[0],
                high,
                &mut pv,
                &mut mv,
                &mut score,
            );
            // A remaining column can decrease the actual last row by at most 1.
            if score - (target.len() - c - 1) as isize > k as isize {
                return None;
            }
        }
        return (score <= k as isize).then_some(score as usize);
    }

    let pass = ColumnPass {
        profile,
        target,
        bound: k,
        stop: target.len(),
    };
    let band = global_band(pass, blocks, Distance)
        .inspect_err(|&columns| *reached = columns)
        .ok()?;
    // A surviving boundary word need not contain an admissible final cell.
    *reached = target.len();
    band.distance(profile.len, k)
}

/// NW band restricted by both accumulated cost and mandatory remaining length
/// imbalance. `stop` may be an interior column for Hirschberg, but `target.len`
/// remains the full dimension: pruning must not mistake the midpoint for an end.
pub(crate) fn global<'a>(
    profile: &Profile,
    target: Sequence<'_>,
    bound: usize,
    stop: usize,
    blocks: &'a mut Vec<Block>,
    trace: Option<&mut Trace>,
) -> Option<Band<'a>> {
    let pass = ColumnPass {
        profile,
        target,
        bound,
        stop,
    };
    match trace {
        Some(trace) => global_band(pass, blocks, trace),
        None => global_band(pass, blocks, Split),
    }
    .ok()
}

pub(crate) struct TraceCapacity {
    pub words: usize,
    /// Extra edits covered by strip rounding. None for column-at-a-time
    /// recording; a strip may also have exactly zero slack.
    pub strip_slack: Option<usize>,
}

pub(crate) fn trace_capacity(profile: &Profile, n: usize, k: usize) -> TraceCapacity {
    recording_capacity(profile, n, k, <&mut Trace>::FULL_TRACE)
}

pub(crate) fn checkpoint_width(profile: &Profile, n: usize, k: usize) -> usize {
    recording_capacity(profile, n, k, false).words
}

fn recording_capacity(profile: &Profile, n: usize, k: usize, _trace: bool) -> TraceCapacity {
    #[cfg(all(
        any(feature = "avx2", feature = "avx512"),
        target_arch = "x86_64",
        target_pointer_width = "64"
    ))]
    if let Some(kernel) = strips::Kernel::select(profile, n, k, _trace) {
        return kernel.trace_capacity(profile, k);
    }
    let _ = n;
    // In column j, let r and R be the bottom rows of the first and last
    // retained words (including padding). Scores are at least |row - j|.
    // The two cheap edge tests in global_band therefore imply
    //   2r >= 2j + m - n - k,   2R <= 2j + m - n + k + 127.
    // Strong pruning only shrinks this interval. R-r is a multiple of 64,
    // so at most ceil(k/64) words follow the first, even on a failed pass.
    TraceCapacity {
        words: profile.blocks.min(1 + k.div_ceil(64)),
        strip_slack: None,
    }
}

// Compare fixed windows using the existing profile. A projected edit rate
// includes headroom but is never a bound: the windows may not even align.
fn project<const WORDS: usize>(
    profile: &Profile,
    target: Sequence<'_>,
    first_word: usize,
    start: usize,
) -> usize {
    let window = 64 * WORDS;
    count!(columns: window, words: window * WORDS);
    let mut blocks: [Block; WORDS] = std::array::from_fn(|i| Block::new(((i + 1) * 64) as isize));
    for c in start..start + window {
        let row = profile.row(target.at(c));
        let mut carry = Deltas::ANCHORED;
        advance_words(
            &mut blocks,
            &row[first_word..first_word + WORDS],
            &mut carry,
        );
    }
    let overlap = profile.len.min(target.len());
    let edits = blocks[WORDS - 1].score as usize;
    let rate = edits + edits.div_ceil(4);
    (overlap / window)
        .saturating_mul(rate)
        .saturating_add((overlap % window * rate).div_ceil(window))
}

/// Center a sample in each input, rounding both starts back by the same
/// amount to keep the query word-aligned.
pub(crate) fn center_projection<const WORDS: usize>(
    profile: &Profile,
    target: Sequence<'_>,
) -> usize {
    let window = 64 * WORDS;
    debug_assert!(profile.len.min(target.len()) >= window + 128);
    let center = (profile.len - window) / 2;
    project::<WORDS>(
        profile,
        target,
        center / 64,
        (target.len() - window) / 2 - center % 64,
    )
}

/// Compare word-aligned windows in the existing equality profile. At the far
/// end, skip the same number of trailing bytes in both inputs so their ends
/// stay aligned even for unequal lengths. No new profile or heap storage.
pub(crate) fn retry_projection(
    profile: &Profile,
    target: Sequence<'_>,
    slack: usize,
    doubled: usize,
) -> usize {
    const WORDS: usize = 4;
    const WINDOW: usize = 64 * WORDS;
    let n = target.len();
    let overlap = profile.len.min(n);
    if overlap < 4 * WINDOW || profile.len.abs_diff(n) >= overlap / 4 || doubled == overlap {
        return doubled;
    }
    let prefix = project::<WORDS>(profile, target, 0, 0);
    let single = slack.saturating_mul(4);
    if prefix <= single {
        return prefix;
    }
    let suffix = project::<WORDS>(
        profile,
        target,
        profile.len / 64 - WORDS,
        n - profile.len % 64 - WINDOW,
    );
    let ends = single.max(prefix.min(suffix)).min(overlap);
    let pair = single.saturating_mul(4);
    if ends <= pair {
        return ends;
    }

    let middle = center_projection::<WORDS>(profile, target);
    // Only the part supported by all three estimates can exceed 16x.
    // Even if every sample is an outlier, slack on a miss was < D - gap.
    pair.max(ends.min(middle)).min(pair.saturating_mul(4))
}

/// Visit the requested one-based column. The consumer supplies its next site
/// (or usize::MAX when done), so a tiled backend need not materialize others.
pub(crate) fn global_recording<'a>(
    profile: &Profile,
    target: Sequence<'_>,
    bound: usize,
    stop: usize,
    blocks: &'a mut Vec<Block>,
    next: usize,
    record: impl FnMut(usize, Band<'_>) -> usize,
) -> Option<Band<'a>> {
    let pass = ColumnPass {
        profile,
        target,
        bound,
        stop,
    };
    global_band(pass, blocks, Checkpoints { next, record }).ok()
}

// Each pass has one statically selected consumer. Column kernels offer the
// pruned band after each step. Strips can instead write a dense trace in place
// or stop at the next requested column and offer just that final band.
trait Recording {
    const ROLE: &'static str;
    const FULL_TRACE: bool = false;

    // Slice the active band only when the consumer needs it. In particular,
    // don't pay for a second range check per column in a score-only pass.
    #[inline]
    fn column<'a>(&mut self, _: usize, _: impl FnOnce() -> Band<'a>) {}

    #[cfg(all(
        any(feature = "avx2", feature = "avx512"),
        target_arch = "x86_64",
        target_pointer_width = "64"
    ))]
    fn strip(&mut self, stop: usize) -> strips::Output<'_> {
        strips::Output::ScoreUntil(stop)
    }
}

// Keep full-distance and split calls distinct so the compiler can specialize
// the former for stop == target.len() and matching scratch/profile widths.
struct Distance;
struct Split;

impl Recording for Distance {
    const ROLE: &'static str = "distance";
}

impl Recording for Split {
    const ROLE: &'static str = "split";
}

impl Recording for &mut Trace {
    const ROLE: &'static str = "trace";
    const FULL_TRACE: bool = true;

    #[inline]
    fn column<'a>(&mut self, _: usize, band: impl FnOnce() -> Band<'a>) {
        self.push(band());
    }

    #[cfg(all(
        any(feature = "avx2", feature = "avx512"),
        target_arch = "x86_64",
        target_pointer_width = "64"
    ))]
    fn strip(&mut self, _: usize) -> strips::Output<'_> {
        strips::Output::Trace(self)
    }
}

struct Checkpoints<F> {
    next: usize,
    record: F,
}

impl<F: FnMut(usize, Band<'_>) -> usize> Recording for Checkpoints<F> {
    const ROLE: &'static str = "checkpoint";

    #[inline]
    fn column<'a>(&mut self, column: usize, band: impl FnOnce() -> Band<'a>) {
        if column == self.next {
            self.next = (self.record)(column, band());
            debug_assert!(self.next > column);
        }
    }

    #[cfg(all(
        any(feature = "avx2", feature = "avx512"),
        target_arch = "x86_64",
        target_pointer_width = "64"
    ))]
    fn strip(&mut self, stop: usize) -> strips::Output<'_> {
        strips::Output::ScoreUntil(stop.min(self.next))
    }
}

// A miss returns the number of columns traversed for distance_trial's retry
// estimate. A length-bound rejection has not visited any column.
#[inline]
fn global_band<'a, R: Recording>(
    pass: ColumnPass<'_>,
    blocks: &'a mut Vec<Block>,
    recording: R,
) -> Result<Band<'a>, usize> {
    let _purpose = R::ROLE;
    if pass.profile.len.abs_diff(pass.target.len()) > pass.bound {
        return Err(0);
    }
    count!(attempts: 1);
    #[cfg(all(
        any(feature = "avx2", feature = "avx512"),
        target_arch = "x86_64",
        target_pointer_width = "64"
    ))]
    if let Some(kernel) = strips::Kernel::select(pass.profile, pass.stop, pass.bound, R::FULL_TRACE)
    {
        let active = kernel.run(
            pass.profile,
            pass.target,
            pass.bound,
            pass.stop,
            blocks,
            recording,
        )?;
        return Ok(Band {
            first: active.start,
            blocks: &blocks[active],
        });
    }

    #[cfg(all(
        feature = "neon",
        target_arch = "aarch64",
        target_feature = "neon",
        target_endian = "little",
        target_pointer_width = "64"
    ))]
    if let Some(advance) = neon::select(pass.profile, pass.bound, pass.stop, _purpose) {
        return global_columns(pass, blocks, recording, advance);
    }
    global_columns(pass, blocks, recording, advance_words)
}

#[derive(Clone, Copy)]
struct ColumnPass<'a> {
    profile: &'a Profile,
    target: Sequence<'a>,
    bound: usize,
    stop: usize,
}

// Column backends share the entire band and recording policy, including
// trace_capacity's exact width bound and the point at which a pass fails.
fn global_columns<'a>(
    pass: ColumnPass<'_>,
    blocks: &'a mut Vec<Block>,
    mut recording: impl Recording,
    mut advance: impl FnMut(&mut [Block], &[u64], &mut Deltas) -> isize,
) -> Result<Band<'a>, usize> {
    let ColumnPass {
        profile,
        target,
        bound,
        stop,
    } = pass;
    let (m, n, count) = (profile.len as isize, target.len() as isize, profile.blocks);
    let mut k = bound.min(profile.len.max(target.len())) as isize;
    let padding = count as isize * 64 - m;
    let mut first = 0;
    let mut end = count.min(((k.min((k + m - n) / 2) + 1) as usize).div_ceil(64));
    // Full passes can reach every word. Keep the scratch and profile widths
    // equal so the inner loop needs only one upper-bound check. For a split
    // column, the bottom-row bound in trace_capacity allows one extra word.
    let reach = if stop == target.len() {
        count
    } else {
        count.min(1 + (stop + ((k + m - n) / 2) as usize).div_ceil(64))
    };
    if blocks.len() < reach {
        blocks.resize(
            reach,
            Block {
                p: 0,
                m: 0,
                score: 0,
            },
        );
    }
    let blocks = &mut blocks[..reach];
    for (b, block) in blocks[..end].iter_mut().enumerate() {
        *block = Block::new((b as isize + 1) * 64);
    }

    for c in 0..stop {
        count!(columns: 1, words: end - first);
        let row = profile.row(target.at(c));
        let mut carry = Deltas::ANCHORED;
        // The last block's score stays in a register: the band checks below
        // reload a score from memory only after the band actually shrinks.
        let mut last_score = advance(&mut blocks[first..end], &row[first..end], &mut carry);
        let c = c as isize;
        let remaining = n - c - 1;
        let below = m - end as isize * 64;
        k = k.min(last_score + remaining.max(below) + if end == count { padding } else { 0 });

        // At this row the two remaining lengths match. An edge word pays
        // for the unavoidable length gap, with 63 rows of score slack.
        let diagonal = m - remaining;
        let excess = |word: usize| (word as isize * 64 - diagonal).max(0);

        // Undo the carry to recover the previous column's bottom score.
        // A new word starts 64 higher and can improve by at most one.
        // Its best case therefore uses all 63 rows of slack.
        let previous = last_score - carry.value();
        if end < count && previous + excess(end) <= k {
            count!(words: 1);
            let mut block = Block::new(previous + 64);
            block.advance(row[end], carry, 63);
            last_score = block.score;
            blocks[end] = block;
            end += 1;
        }
        while end > first {
            if last_score + excess(end - 1) < k + 64 {
                break;
            }
            end -= 1;
            if end > first {
                last_score = blocks[end - 1].score;
            }
        }
        while first < end {
            let score = blocks[first].score;
            let first_row = first as isize * 64 + 1;
            if score + (diagonal - first_row).max(0) < k + 64 {
                break;
            }
            first += 1;
        }
        // Periodically recover the slack with exact edge-cell bounds.
        if c % 2048 == 0 {
            while end > first {
                let b = end - 1;
                let cells = if end == count {
                    64 - padding as usize
                } else {
                    64
                };
                let viable = (0..cells).rev().any(|i| {
                    let s = blocks[b].value(i);
                    s <= k && (b * 64 + i) as isize <= k - s - n + c + m + 1
                });
                if viable {
                    break;
                }
                end -= 1;
            }
            while first < end {
                let cells = if first + 1 == count {
                    64 - padding as usize
                } else {
                    64
                };
                let viable = (0..cells).rev().any(|i| {
                    let s = blocks[first].value(i);
                    s <= k && (first * 64 + i) as isize >= s - k - n + c + m
                });
                if viable {
                    break;
                }
                first += 1;
            }
        }
        if first == end {
            return Err(c as usize + 1);
        }
        recording.column(c as usize + 1, || Band {
            first,
            blocks: &blocks[first..end],
        });
    }

    Ok(Band {
        first,
        blocks: &blocks[first..end],
    })
}

enum SemiEnds<'a> {
    ScoreOnly,
    Visit(&'a mut dyn FnMut(usize, usize) -> bool),
    All(&'a mut Vec<isize>, &'a mut Result<(), AlignError>),
    First(&'a mut usize, isize),
    LastAnchored(&'a mut usize),
}

struct SemiBest<'a> {
    k: isize,
    distance: Option<usize>,
    ends: SemiEnds<'a>,
}

impl SemiBest<'_> {
    /// Record an admissible score. Only searches with no more relevant ties stop at zero.
    #[inline]
    fn report(&mut self, score: isize, offset: usize) -> bool {
        if score > self.k {
            return false;
        }
        self.distance = Some(score as usize);
        match &mut self.ends {
            // All scores through the original cutoff remain relevant.
            SemiEnds::Visit(visit) => visit(offset, score as usize),
            SemiEnds::All(ends, storage) => {
                if score < self.k {
                    ends.clear();
                }
                if ends.len() == ends.capacity() && ends.try_reserve(1).is_err() {
                    **storage = Err(AlignError::InputTooLong);
                    return true;
                }
                ends.push(inclusive_end(offset));
                self.k = score;
                false
            }
            SemiEnds::First(consumed, stop_at) => {
                **consumed = offset;
                if score <= *stop_at {
                    return true;
                }
                self.k = score - 1;
                false
            }
            SemiEnds::LastAnchored(consumed) => {
                **consumed = offset;
                self.k = score;
                score == 0 // A zero-cost anchored match has exactly one length.
            }
            SemiEnds::ScoreOnly if score == 0 => true,
            SemiEnds::ScoreOnly => {
                self.k = score - 1; // Ties cannot improve a score-only result.
                false
            }
        }
    }
}

fn semi_single<const FREE: bool>(
    profile: &Profile,
    target: impl Iterator<Item = u8>,
    best: &mut SemiBest<'_>,
) {
    let (mut pv, mut mv, mut score) = (u64::MAX, 0, profile.len as isize);
    let high = 1 << (profile.len - 1);
    for (c, symbol) in target.enumerate() {
        if !FREE && c >= profile.len + best.k as usize {
            break;
        }
        count!(columns: 1, words: 1);
        advance_single::<FREE>(profile.row(symbol)[0], high, &mut pv, &mut mv, &mut score);
        if best.report(score, c + 1) {
            break;
        }
    }
}

pub(crate) fn semiglobal(
    profile: &Profile,
    target: impl Iterator<Item = u8>,
    bound: usize,
    free: bool,
    blocks: &mut Vec<Block>,
) -> Option<usize> {
    semi_search(profile, target, bound, free, SemiEnds::ScoreOnly, blocks)
}

pub(crate) fn infix_endpoints(
    profile: &Profile,
    target: &[u8],
    bound: usize,
    blocks: &mut Vec<Block>,
    mut visit: impl FnMut(usize, usize) -> ControlFlow<()>,
) -> ControlFlow<()> {
    let mut flow = ControlFlow::Continue(());
    semi_search(
        profile,
        target.iter().copied(),
        bound,
        true,
        SemiEnds::Visit(&mut |end, score| {
            flow = visit(end, score);
            flow.is_break()
        }),
        blocks,
    );
    flow
}

// For nonempty inputs Edlib observes the empty prefix only via the padding
// of a partial word. This affects reported ends, never the mathematical score.
pub(crate) fn reports_origin(m: usize) -> bool {
    m % 64 != 0
}

pub(crate) fn semiglobal_all(
    profile: &Profile,
    target: &[u8],
    bound: usize,
    free: bool,
    ends: &mut Vec<isize>,
    blocks: &mut Vec<Block>,
) -> Result<Option<usize>, AlignError> {
    ends.clear();
    let mut storage = Ok(());
    let m = profile.len;
    // Every infix end admits the empty span at cost m. Seek a strict
    // improvement before allocating space for potentially temporary ties.
    // Prefix alignment has no such guarantee at each end.
    let defer_empty = free && bound >= m;
    let score = if free && m == 1 {
        // Every matching byte is an optimal end. Reserve only for actual
        // hits; a target with no hits falls through to the empty-span ties.
        let matches = |&b: &u8| profile.matches(0, b);
        let hits = target.iter().copied().filter(matches).count();
        ends.try_reserve_exact(hits)
            .map_err(|_| AlignError::InputTooLong)?;
        if hits == target.len() {
            ends.extend(0..hits as isize);
        } else if hits != 0 {
            ends.extend(
                target
                    .iter()
                    .enumerate()
                    .filter_map(|(i, b)| matches(b).then_some(i as isize)),
            );
        }
        (hits != 0).then_some(0)
    } else {
        semi_search(
            profile,
            target.iter().copied(),
            if defer_empty { m - 1 } else { bound },
            free,
            SemiEnds::All(ends, &mut storage),
            blocks,
        )
    };
    storage?;
    if defer_empty && score.is_none() {
        let first = usize::from(!reports_origin(m));
        ends.try_reserve_exact(target.len() + 1 - first)
            .map_err(|_| AlignError::InputTooLong)?;
        ends.extend((first..=target.len()).map(inclusive_end));
        return Ok(Some(m));
    }
    Ok(score)
}

/// First improving end at or below `stop_at`, or the first optimal end
/// if no such improvement occurs. A nonzero stop needs a continuation.
pub(crate) fn semiglobal_first(
    profile: &Profile,
    target: impl Iterator<Item = u8>,
    bound: usize,
    free: bool,
    stop_at: isize,
    blocks: &mut Vec<Block>,
) -> Option<(usize, usize)> {
    let mut consumed = 0;
    let score = semi_search(
        profile,
        target,
        bound,
        free,
        SemiEnds::First(&mut consumed, stop_at),
        blocks,
    )?;
    Some((score, consumed))
}

/// Score and length of the longest optimal prefix in traversal order.
pub(crate) fn anchored_last(
    profile: &Profile,
    target: impl Iterator<Item = u8>,
    bound: usize,
    blocks: &mut Vec<Block>,
) -> Option<(usize, usize)> {
    let mut consumed = 0;
    let score = semi_search(
        profile,
        target,
        bound,
        false,
        SemiEnds::LastAnchored(&mut consumed),
        blocks,
    )?;
    Some((score, consumed))
}

fn semi_search(
    profile: &Profile,
    target: impl Iterator<Item = u8>,
    bound: usize,
    free: bool,
    ends: SemiEnds<'_>,
    blocks: &mut Vec<Block>,
) -> Option<usize> {
    count!(attempts: 1);
    let mut best = SemiBest {
        k: bound.min(profile.len) as isize,
        distance: None,
        ends,
    };
    if (reports_origin(profile.len) || !matches!(best.ends, SemiEnds::All(..)))
        && best.report(profile.len as isize, 0)
    {
        return best.distance;
    }
    if profile.len <= 64 {
        if free {
            semi_single::<true>(profile, target, &mut best);
        } else {
            semi_single::<false>(profile, target, &mut best);
        }
    } else {
        semi_blocks(profile, target, free, &mut best, blocks);
    }
    best.distance
}

/// Advance one semiglobal column and return the exclusive bottom block.
/// The caller owns pruning of the leading edge (free starts must keep row
/// zero), periodic reductions, and the meaning of a last-row hit.
#[inline(always)]
pub(crate) fn advance_semi(
    profile: &Profile,
    symbol: u8,
    blocks: &mut Vec<Block>,
    first: usize,
    k: isize,
    carry: Deltas,
) -> usize {
    advance_semi_with(profile, symbol, blocks, first, k, carry, advance_words)
}

#[inline(always)]
fn advance_semi_with(
    profile: &Profile,
    symbol: u8,
    blocks: &mut Vec<Block>,
    first: usize,
    k: isize,
    mut carry: Deltas,
    mut advance: impl FnMut(&mut [Block], &[u64], &mut Deltas) -> isize,
) -> usize {
    let mut end = blocks.len();
    count!(columns: 1, words: end - first);
    let row = profile.row(symbol);
    let full = profile.len / 64;
    let full_end = end.min(full);
    let bottom = advance(
        &mut blocks[first..full_end],
        &row[first..full_end],
        &mut carry,
    );
    if end > full {
        // Score the last real row directly, regardless of profile padding.
        blocks[full].advance(row[full], carry, profile.len % 64 - 1);
    }
    if end < profile.blocks && bottom - carry.value() <= k && (row[end] & 1 != 0 || carry.m != 0) {
        // A match or a -1 carry opens the next word. Its previous column
        // consists of deletions from the preceding bottom cell.
        let w = profile.width(end);
        count!(words: 1);
        let mut block = Block::new(bottom - carry.value() + w as isize);
        block.advance(row[end], carry, w - 1);
        blocks.push(block);
        end += 1;
    } else {
        while end > first && blocks[end - 1].score >= k + 64 {
            end -= 1;
        }
    }
    end
}

#[inline]
fn semi_blocks(
    profile: &Profile,
    target: impl Iterator<Item = u8>,
    free: bool,
    best: &mut SemiBest<'_>,
    blocks: &mut Vec<Block>,
) {
    #[cfg(all(
        feature = "neon",
        target_arch = "aarch64",
        target_feature = "neon",
        target_endian = "little",
        target_pointer_width = "64"
    ))]
    if free
        && let Some(advance) = neon::select(profile, best.k as usize, target.size_hint().0, "infix")
    {
        return semi_columns(profile, target, free, best, blocks, advance);
    }
    #[cfg(all(
        any(feature = "avx2", feature = "avx512"),
        target_arch = "x86_64",
        target_pointer_width = "64"
    ))]
    if free && let Some(advance) = strips::Kernel::infix(profile, target.size_hint().0) {
        return semi_columns(profile, target, free, best, blocks, advance);
    }
    semi_columns(profile, target, free, best, blocks, advance_words);
}

fn semi_columns(
    profile: &Profile,
    target: impl Iterator<Item = u8>,
    free: bool,
    best: &mut SemiBest<'_>,
    blocks: &mut Vec<Block>,
    mut advance: impl FnMut(&mut [Block], &[u64], &mut Deltas) -> isize,
) {
    let count = profile.blocks;
    let mut first = 0;
    let end = count.min((best.k as usize + 1).div_ceil(64));
    blocks.clear();
    blocks.extend((1..=end).map(|b| Block::new((b * 64).min(profile.len) as isize)));
    let carry = Deltas {
        p: u64::from(!free),
        m: 0,
    };
    for (c, symbol) in target.enumerate() {
        let k = best.k;
        let mut end = advance_semi_with(profile, symbol, blocks, first, k, carry, &mut advance);
        if c % 2048 == 0 {
            while end > first && blocks[end - 1].all_larger(k, profile.width(end - 1)) {
                end -= 1;
            }
        }
        if free {
            // A match can start at the next column even if this one missed.
            end = end.max(1);
        } else {
            while first < end && blocks[first].score >= k + 64 {
                first += 1;
            }
            if c % 2048 == 0 {
                while first < end && blocks[first].all_larger(k, profile.width(first)) {
                    first += 1;
                }
            }
        }
        if end <= first {
            break;
        }
        blocks.truncate(end);
        if end == count && best.report(blocks[end - 1].score, c + 1) {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        EqualityPair, Fresh, Profile, Sequence, Trace, Workspace, distance_global, global,
        horizontal, semiglobal, trace_single,
    };

    fn pass_bounds(
        query: &[u8],
        target: &[u8],
        pairs: &[EqualityPair],
        distance: usize,
    ) -> Vec<usize> {
        let profile = Profile::new(Sequence::new(query), pairs).unwrap();
        let seq = Sequence::new(target);
        let budget = crate::search::Budget::global(query.len(), target.len(), None);
        let mut bounds = Vec::new();
        let mut blocks = Vec::new();
        let score = budget.search_global(&profile, seq, None, |k, reached| {
            bounds.push(k);
            super::distance_trial(&profile, seq, k, &mut blocks, reached)
        });
        assert_eq!(score, Some(distance));
        eprintln!("n={} d={distance} pass bounds={bounds:?}", target.len());
        bounds
    }

    #[test]
    fn global_masks_account_for_alphabet_and_equality_partners() {
        let dense: Vec<_> = (0..=255).cycle().take(4096).collect();
        let sparse = [b'A'; 4097];
        let short = Sequence::new(&dense);
        let long = Sequence::new(&sparse);
        let pairs = [EqualityPair::new(b'B', b'C')];
        let (profile, _) = Profile::global_pair(short, long, &pairs).unwrap();
        assert_eq!(profile.words.len(), 2 * sparse.len().div_ceil(64));

        // A uniform input can also have a large profile through its partners.
        let pairs: Vec<_> = (1..=254).map(|b| EqualityPair::new(0, b)).collect();
        let short = Sequence::new(&[0; 128]);
        let long = Sequence::new(&[255; 129]);
        let (profile, _) = Profile::global_pair(short, long, &pairs).unwrap();
        assert_eq!(profile.words.len(), 6);
    }

    #[test]
    fn oversized_trace_returns_a_size_error_before_allocation() {
        let too_many_blocks = isize::MAX as usize / size_of::<super::Block>() + 1;
        for (blocks, columns) in [(usize::MAX, 2), (too_many_blocks, 1)] {
            assert!(matches!(
                Trace::new(blocks, columns),
                Err(crate::AlignError::InputTooLong)
            ));
        }
    }

    #[test]
    fn recording_fits_the_planned_band_across_partial_words_and_strip_edges() {
        for m in [65usize, 127, 128, 129, 447, 512, 513, 2049] {
            let q = vec![b'A'; m];
            let profile = Profile::new(Sequence::new(&q), &[]).unwrap();
            let mut scratch = profile.scratch().unwrap();
            for n in [15, 16, 17, 31, 32, 33, 95, 96, 97, m - 1, m, m + 1, m + 63] {
                let mut t = vec![b'A'; n];
                let gap = m.abs_diff(n);
                for slack in [0, 1, 63, 64, 65, 127, 128, 191, 192, 193, 194] {
                    let k = (gap + slack).min(m.max(n));
                    let width = super::trace_capacity(&profile, n, k).words;
                    let mut trace = Trace::new(width, n).unwrap();
                    for last in [b'A', b'B'] {
                        t[n - 1] = last;
                        trace.clear();
                        let d = gap + usize::from(last == b'B' && n <= m);
                        let got = global(
                            &profile,
                            Sequence::new(&t),
                            k,
                            n,
                            &mut scratch,
                            Some(&mut trace),
                        )
                        .and_then(|b| b.distance(m, k));
                        assert_eq!(got, (d <= k).then_some(d), "m={m} n={n} k={k}");
                        assert!(trace.columns.iter().all(|(_, r)| r.len() <= width));
                        if got.is_some() {
                            assert_eq!(trace.columns.len(), n);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn checkpoints_stop_inside_strips_and_leave_the_split_band_live() {
        let query = [b'A'; 2049];
        let mut text = query;
        for b in text.iter_mut().step_by(17) {
            *b = b'B';
        }
        let profile = Profile::new(Sequence::new(&query), &[]).unwrap();
        let mut blocks = profile.scratch().unwrap();
        for stop in [1025, text.len()] {
            let sites = [1, 31, 32, 33, 63, 65, 513, 1024];
            let mut seen = 0;
            let end = super::global_recording(
                &profile,
                Sequence::new(&text),
                1024,
                stop,
                &mut blocks,
                sites[0],
                |column, band| {
                    assert_eq!(column, sites[seen]);
                    // Each B must cost one edit; substitutions attain this bound.
                    assert_eq!(band.value(column), Some(column.div_ceil(17) as isize));
                    seen += 1;
                    sites.get(seen).copied().unwrap_or(usize::MAX)
                },
            )
            .unwrap();
            assert_eq!(seen, sites.len());
            assert_eq!(end.value(stop), Some(stop.div_ceil(17) as isize));
        }
    }

    #[test]
    fn sparse_retry_does_not_extrapolate_the_trimmed_end_mismatches() {
        // A mismatch in each 256-byte end sample overstates the actual
        // edit rate. Every B must cost one edit, so we know the optimum.
        let query = vec![b'A'; 65_536];
        let mut target = query.clone();
        for byte in target.iter_mut().step_by(512) {
            *byte = b'B';
        }
        *target.last_mut().unwrap() = b'B';
        let d = target.iter().filter(|&&b| b == b'B').count();
        let bounds = pass_bounds(&query, &target, &[], d);
        assert!(bounds.iter().all(|&k| k <= 2 * d), "{bounds:?}");
    }

    #[test]
    fn fixed_prefix_retry_bounds() {
        for n in [4096, 8192] {
            let query = vec![b'A'; n];
            let mut target = query.clone();
            target[..512].fill(b'B');
            let bounds = pass_bounds(&query, &target, &[], 512);
            assert_eq!(bounds[0], 64);
            assert!(bounds[1] <= 4 * bounds[0], "{bounds:?}");
            assert!(bounds.iter().all(|&k| k <= 512), "{bounds:?}");
        }
    }

    #[test]
    fn localized_and_distributed_retry_bounds() {
        let pairs = [EqualityPair::new(b'A', b'B')];
        for n in [4096, 16397] {
            let query = vec![b'A'; n];
            // Literal mismatches are everywhere; only X requires an edit.
            for start in [n / 2 - 256, n - 512] {
                let mut target = vec![b'B'; n];
                target[start..start + 512].fill(b'X');
                let bounds = pass_bounds(&query, &target, &pairs, 512);
                assert!(
                    bounds[1] <= 256 && *bounds.last().unwrap() <= 512,
                    "{bounds:?}"
                );
            }
            let mut target = vec![b'B'; n];
            target[..256].fill(b'X');
            // One true edit, not just a positive/nonzero second sample, must
            // not unlock the arbitrarily large projection from the prefix.
            target[n - 64] = b'X';
            let bounds = pass_bounds(&query, &target, &pairs, 257);
            assert!(bounds[1] <= 256, "{bounds:?}");
            let end = n - n % 64;
            target[end - 256..end].fill(b'X');
            let bounds = pass_bounds(&query, &target, &pairs, 512);
            // Two saturated ends without middle support cannot exceed 16x.
            assert!(bounds.iter().sum::<usize>() <= 64 + 1024, "{bounds:?}");

            // Move 128 edits from each end into the center, preserving D
            // while making all three projections grow with sequence length.
            target[128..256].fill(b'B');
            target[end - 256..end - 128].fill(b'B');
            let mid = (n - 256) / 128 * 64;
            target[mid..mid + 256].fill(b'X');
            let bounds = pass_bounds(&query, &target, &pairs, 512);
            assert!(bounds.iter().sum::<usize>() <= 64 + 4096, "{bounds:?}");
        }
    }

    #[test]
    fn corroborated_dense_retry_skips_failed_passes() {
        let mut rng = 0x13a9_f21du32;
        let mut next = || {
            rng ^= rng << 13;
            rng ^= rng >> 17;
            rng ^= rng << 5;
            rng
        };
        for rate in [15, 42] {
            let query: Vec<_> = (0..8193).map(|_| (next() % 255) as u8).collect();
            let target: Vec<_> = query
                .iter()
                .map(|&b| if next() % 100 < rate { 255 } else { b })
                .collect();
            let edits = target.iter().filter(|&&b| b == 255).count();
            let bounds = pass_bounds(&query, &target, &[], edits);
            // A genuinely dense sample should skip the unsuccessful 1024
            // pass, without giving up the length-independent global ceiling.
            assert!(
                edits > 1024 && bounds[1] > 1024 && bounds.len() <= 3,
                "{bounds:?}"
            );
            assert!(
                bounds.windows(2).all(|w| w[0] < w[1] && w[1] <= 64 * w[0]),
                "{bounds:?}"
            );
        }
    }

    #[test]
    fn score_only_infix_stops_on_the_first_exact_end() {
        let target = vec![b'a'; 1_000_000];
        for len in [1, 64, 65, 129] {
            let profile = Profile::new(Sequence::new(&target[..len]), &[]).unwrap();
            for bound in [0, usize::MAX] {
                let mut columns = 0;
                let counted = target.iter().copied().inspect(|_| columns += 1);
                assert_eq!(
                    semiglobal(&profile, counted, bound, true, &mut Vec::new()),
                    Some(0)
                );
                assert_eq!(columns, len, "query length {len}, cutoff {bound}");
            }
        }
    }

    /// The scatter construction, kept only as the bit-plane test oracle.
    fn scatter_words(profile: &Profile, query: Sequence<'_>) -> Vec<u64> {
        let rows = profile.words.len() / profile.blocks;
        let mut words = vec![0; rows * profile.blocks];
        for i in 0..query.len() {
            words[profile.indices[query.at(i) as usize] as usize * profile.blocks + i / 64] |=
                1 << (i % 64);
        }
        words
    }

    #[test]
    fn bit_plane_profiles_equal_scatter_profiles() {
        let mut state = 0x9e37_79b9_u32;
        let mut next = |bound: u32| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state % bound
        };
        let pairs = [EqualityPair::new(b'A', b'z'), EqualityPair::new(b'q', b'C')];
        // Uniform masks, two and three bit planes, and the scatter fallback.
        for symbols in 1..=9u32 {
            for len in [1, 2, 31, 63, 64, 65, 127, 128, 129, 200, 513] {
                let query: Vec<u8> = (0..len)
                    .map(|_| b"ACGTNacgt"[next(symbols) as usize])
                    .collect();
                for reverse in [false, true] {
                    for extra in [&pairs[..0], &pairs[..]] {
                        let sequence = if reverse {
                            Sequence::reversed(&query)
                        } else {
                            Sequence::new(&query)
                        };
                        let profile = Profile::new(sequence, extra).unwrap();
                        let mut expected = scatter_words(&profile, sequence);
                        if extra.is_empty() {
                            let anchored = Fresh.profile::<false>(sequence, &[]).unwrap();
                            assert_eq!(anchored.words, expected);
                        } else {
                            Profile::add_equalities(
                                &mut expected,
                                &profile.indices,
                                profile.blocks,
                                sequence,
                                extra,
                            );
                        }
                        if len % 64 != 0 {
                            for row in expected.chunks_exact_mut(profile.blocks) {
                                row[profile.blocks - 1] |= u64::MAX << (len % 64);
                            }
                        }
                        assert_eq!(
                            profile.words, expected,
                            "{symbols} symbols, length {len}, reverse {reverse}"
                        );
                    }
                }
            }
        }
    }

    /// Myers' original formulation, kept only as the test oracle.
    fn reference(eq: u64, pv: u64, mv: u64) -> (u64, u64) {
        let xh = ((eq & pv).wrapping_add(pv) ^ pv) | eq;
        (mv | !(xh | pv), pv & xh)
    }

    #[test]
    fn shortened_horizontal_deltas_equal_myers_expressions() {
        let edges = [
            0,
            1,
            u64::MAX,
            u64::MAX - 1,
            1 << 63,
            (1 << 63) - 1,
            0x5555_5555_5555_5555,
        ];
        for &eq in &edges {
            for &pv in &edges {
                for &mv in &edges {
                    assert_eq!(horizontal(eq, pv, mv), reference(eq, pv, mv));
                }
            }
        }
        // SplitMix64: deterministic words, including carries across every bit.
        let mut state = 0x5eed_ed1b_4285_fee6_u64;
        let mut next = || {
            state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let mut z = state;
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            z ^ (z >> 31)
        };
        for _ in 0..1_000_000 {
            let (eq, pv) = (next(), next());
            // Valid Myers states never set a bit in both Pv and Mv.
            let mv = next() & !pv;
            assert_eq!(horizontal(eq, pv, mv), reference(eq, pv, mv));
        }
    }

    #[test]
    fn single_block_traces_equal_banded_global_traces() {
        let mut state = 0x7ace_5eed_u32;
        let mut next = |bound: u32| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state % bound
        };
        let pairs = [EqualityPair::new(b'A', b'C')];
        // Exact optimal bounds, including distance 0 and length-imbalanced
        // targets, every one-block query length, padding and equalities.
        for symbols in [1, 2, 4, 9] {
            for len in 1..=64 {
                for extra in [&pairs[..0], &pairs[..]] {
                    for _ in 0..4 {
                        let query: Vec<u8> = (0..len)
                            .map(|_| b"ACGTNacgt"[next(symbols) as usize])
                            .collect();
                        let n = 1 + next(3 * len as u32) as usize;
                        let target: Vec<u8> = (0..n)
                            .map(|_| b"ACGTNacgt"[next(symbols) as usize])
                            .collect();
                        let profile = Profile::new(Sequence::new(&query), extra).unwrap();
                        let distance = distance_global(
                            &profile,
                            Sequence::new(&target),
                            len.max(n),
                            &mut Vec::new(),
                        )
                        .unwrap();
                        let mut expected = Trace::new(1, n).unwrap();
                        let mut blocks = Vec::new();
                        let column = global(
                            &profile,
                            Sequence::new(&target),
                            distance,
                            n,
                            &mut blocks,
                            Some(&mut expected),
                        )
                        .unwrap();
                        let mut actual = Trace::leaf(1, n).unwrap();
                        let score = trace_single(&profile, Sequence::new(&target), &mut actual);
                        assert_eq!(Some(score), column.value(len));
                        assert_eq!(score, distance as isize);
                        for col in 1..=n {
                            assert_eq!(actual.scores(len, col), expected.scores(len, col));
                            assert_eq!(actual.can_insert(len, col), expected.can_insert(len, col));
                        }
                        let words = |t: &Trace| {
                            t.blocks
                                .iter()
                                .map(|b| (b.p, b.m, b.score))
                                .collect::<Vec<_>>()
                        };
                        assert_eq!(words(&actual), words(&expected), "{query:?} {target:?}");
                    }
                }
            }
        }
    }
}
