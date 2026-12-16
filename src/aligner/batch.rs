use super::{AlignError, EqualityPair, check_lengths};
use crate::kernel::{self, ProfileLayout, Sequence};
use std::ops::{BitOrAssign, ControlFlow, Shl};

#[cfg(all(feature = "neon", target_arch = "aarch64", target_feature = "neon"))]
#[allow(unsafe_code)]
mod neon;

/// Reusable infix search for equal-length queries of 1 to 64 bytes.
///
/// Owns the equality masks. Searches use independent stack storage, so the
/// batch can be shared across threads. No input or result is retained.
/// For a single query of any length, see [`super::InfixQuery`].
///
/// ```
/// use rust_edlib::ShortInfixBatch;
/// use std::ops::ControlFlow;
///
/// let batch = ShortInfixBatch::new(&[b"AC", b"CA"]).unwrap();
/// let mut ends = [Vec::new(), Vec::new()];
/// let flow = batch.endpoints_at_most(b"ACAC", 0, |index, end, score| {
///     ends[index].push((end, score));
///     ControlFlow::Continue(())
/// })?;
/// assert!(flow.is_continue());
/// assert_eq!(ends[0], [(2, 0), (4, 0)]);
/// assert_eq!(ends[1], [(3, 0)]);
/// # Ok::<(), rust_edlib::AlignError>(())
/// ```
pub struct ShortInfixBatch {
    width: usize,
    count: usize,
    indices: [u16; 256],
    rows: usize,
    masks: Masks,
}

// One contiguous table per group, with one 64-byte row per target symbol
// in the compact alphabet. Only the final group can have unused lanes.
const NARROW: usize = 16;
const WIDE: usize = 8;

enum Masks {
    #[cfg(all(feature = "neon", target_arch = "aarch64", target_feature = "neon"))]
    Byte(Vec<[u8; 64]>),
    #[cfg(all(feature = "neon", target_arch = "aarch64", target_feature = "neon"))]
    Half(Vec<[u16; 32]>),
    Narrow(Vec<[u32; NARROW]>),
    Wide(Vec<[u64; WIDE]>),
}

fn pack<W, const N: usize>(
    layout: &ProfileLayout,
    queries: &[&[u8]],
    pairs: &[EqualityPair],
) -> Option<Vec<[W; N]>>
where
    W: Copy + From<u8> + BitOrAssign + Shl<usize, Output = W>,
{
    let size = queries.len().div_ceil(N).checked_mul(layout.rows)?;
    let mut masks = kernel::buffer(size).ok()?;
    masks.resize(size, [W::from(0); N]);
    let mut set = |index: usize, bit: usize, symbol: usize| {
        let row = index / N * layout.rows + layout.indices[symbol] as usize;
        masks[row][index % N] |= W::from(1) << bit;
    };
    for (index, query) in queries.iter().enumerate() {
        for (bit, &byte) in query.iter().enumerate() {
            set(index, bit, byte as usize);
        }
    }
    if layout.extend {
        kernel::extra_matches(queries.iter().copied().map(Sequence::new), pairs, set);
    }
    Some(masks)
}

impl ShortInfixBatch {
    /// Prepare a nonempty batch using literal byte equality.
    ///
    /// Returns `None` for an empty batch, unequal query lengths, a length
    /// outside `1..=64`, or if the masks cannot be allocated.
    pub fn new(queries: &[&[u8]]) -> Option<Self> {
        Self::with_equalities(queries, &[])
    }

    /// Like [`Self::new`], with additional symmetric byte equalities.
    /// Identical bytes always match. Pairs do not chain: `A = B` and
    /// `B = C` do not imply `A = C`.
    pub fn with_equalities(queries: &[&[u8]], pairs: &[EqualityPair]) -> Option<Self> {
        let width = queries.first()?.len();
        if !(1..=64).contains(&width) || queries.iter().any(|q| q.len() != width) {
            return None;
        }
        count!(profiles: queries.len());
        let layout = ProfileLayout::new(queries.iter().copied().map(Sequence::new), pairs);
        // Narrow only when it saves at least one vector. Pack directly from
        // the queries: a batch owns exactly one compact table, never a copy.
        let masks = match width {
            #[cfg(all(feature = "neon", target_arch = "aarch64", target_feature = "neon"))]
            1..=8 if queries.len() > 8 => Masks::Byte(pack(&layout, queries, pairs)?),
            #[cfg(all(feature = "neon", target_arch = "aarch64", target_feature = "neon"))]
            1..=16 if queries.len() > 4 => Masks::Half(pack(&layout, queries, pairs)?),
            1..=32 => Masks::Narrow(pack(&layout, queries, pairs)?),
            _ => Masks::Wide(pack(&layout, queries, pairs)?),
        };
        Some(Self {
            width,
            count: queries.len(),
            indices: layout.indices,
            rows: layout.rows,
            masks,
        })
    }

    /// Length in bytes of each query in the batch, from 1 through 64.
    /// Use this width when preparing a [`ShortOverhang`] for the batch.
    pub const fn query_len(&self) -> usize {
        self.width
    }

    /// Visit `(index, end, score)` once for every exclusive end whose best
    /// suffix of `target[..end]` has distance `score <= k` from query `index`.
    /// This includes end zero when `k` is at least the query length.
    ///
    /// Indices are zero-based input positions, including for duplicate queries.
    /// Ends increase within each query; different queries can interleave.
    /// Return `ControlFlow::Break(())` to stop the whole search immediately.
    ///
    /// # Errors
    /// Returns [`AlignError::InputTooLong`] if the dimensions cannot be accommodated.
    pub fn endpoints_at_most(
        &self,
        target: &[u8],
        k: usize,
        mut visit: impl FnMut(usize, usize, usize) -> ControlFlow<()>,
    ) -> Result<ControlFlow<()>, AlignError> {
        if self.count == 1 {
            return self.query_endpoints_at_most(0, target, k, |end, score| visit(0, end, score));
        }
        check_lengths(self.width, target.len())?;
        if self.width.saturating_sub(target.len()) > k {
            return Ok(ControlFlow::Continue(()));
        }
        #[cfg(all(
            any(feature = "avx2", feature = "avx512"),
            target_arch = "x86_64",
            target_pointer_width = "64"
        ))]
        {
            #[cfg(feature = "avx2")]
            let ymm = avx2::Kernel::detect();
            #[cfg(feature = "avx512")]
            let zmm = avx512::Kernel::detect();
            // Use a ZMM when it replaces two occupied YMM halves.
            #[cfg(all(feature = "avx2", feature = "avx512"))]
            let zmm = zmm.filter(|_| {
                let lanes = if self.width <= 32 { NARROW } else { WIDE };
                self.count > lanes / 2 || ymm.is_none()
            });
            #[cfg(feature = "avx512")]
            if let Some(zmm) = zmm {
                return Ok(zmm.scan(self, target, k, visit));
            }
            #[cfg(feature = "avx2")]
            if let Some(ymm) = ymm {
                return Ok(ymm.scan(self, target, k, visit));
            }
        }
        #[cfg(all(feature = "neon", target_arch = "aarch64", target_feature = "neon"))]
        return Ok(neon::scan(self, target, k, neon::Ends::Infix, visit));

        #[cfg(not(all(feature = "neon", target_arch = "aarch64", target_feature = "neon")))]
        Ok(match &self.masks {
            Masks::Narrow(masks) => self.scan_narrow(masks, target, k, visit),
            Masks::Wide(masks) => self.scan_wide(masks, target, k, visit),
        })
    }

    /// Visit `(end, score)` for just one query, with the same cutoff and
    /// stopping rules as [`Self::endpoints_at_most`]. Reads the selected
    /// lane directly without preparing another profile.
    ///
    /// # Errors
    /// Returns [`AlignError::InputTooLong`] if the dimensions cannot be accommodated.
    ///
    /// # Panics
    /// Panics if `index` is not a zero-based index into the original batch.
    pub fn query_endpoints_at_most(
        &self,
        index: usize,
        target: &[u8],
        k: usize,
        visit: impl FnMut(usize, usize) -> ControlFlow<()>,
    ) -> Result<ControlFlow<()>, AlignError> {
        assert!(index < self.count, "query index out of bounds");
        check_lengths(self.width, target.len())?;
        if self.width.saturating_sub(target.len()) > k {
            return Ok(ControlFlow::Continue(()));
        }
        Ok(match &self.masks {
            #[cfg(all(feature = "neon", target_arch = "aarch64", target_feature = "neon"))]
            Masks::Byte(masks) => self.single(masks, index, target, k, visit),
            #[cfg(all(feature = "neon", target_arch = "aarch64", target_feature = "neon"))]
            Masks::Half(masks) => self.single(masks, index, target, k, visit),
            Masks::Narrow(masks) => self.single(masks, index, target, k, visit),
            Masks::Wide(masks) => self.single(masks, index, target, k, visit),
        })
    }

    // Keep the scalar recurrence out of the multi-backend caller. Inlining
    // there can spill the profile pointer on every target byte.
    #[cfg_attr(
        all(
            any(feature = "avx2", feature = "avx512"),
            target_arch = "x86_64",
            target_pointer_width = "64"
        ),
        inline(never)
    )]
    fn single<W: Copy + Into<u64>, const N: usize>(
        &self,
        masks: &[[W; N]],
        index: usize,
        target: &[u8],
        k: usize,
        mut visit: impl FnMut(usize, usize) -> ControlFlow<()>,
    ) -> ControlFlow<()> {
        count!(attempts: 1);
        if k >= self.width {
            visit(0, self.width)?;
        }
        let start = index / N * self.rows;
        let table = &masks[start..start + self.rows];
        let lane = index % N;
        let high = 1 << (self.width - 1);
        let (mut pv, mut mv, mut score) = (u64::MAX, 0, self.width as isize);
        for (at, &byte) in target.iter().enumerate() {
            count!(columns: 1, words: 1);
            let eq = table[self.indices[byte as usize] as usize][lane].into();
            kernel::advance_single::<true>(eq, high, &mut pv, &mut mv, &mut score);
            if score as usize <= k {
                visit(at + 1, score as usize)?;
            }
        }
        ControlFlow::Continue(())
    }
}

// Advance an infix lane in place and return its horizontal differences.
// Both ordinary and discounted columns use this same recurrence.
macro_rules! advance_lane {
    ($pv:expr, $mv:expr, $eq:expr) => {{
        let p = $pv;
        let m = $mv;
        let x = $eq | m;
        let d = (((x & p).wrapping_add(p)) ^ p) | x;
        let ph = m | !(d | p);
        let mh = d & p;
        $pv = (mh << 1) | !(d | (ph << 1));
        $mv = (ph << 1) & d;
        (ph, mh)
    }};
}

// Each backend specializes the same two mask layouts. The token and the
// target-feature functions stay private to the corresponding ISA module.
#[cfg(all(
    any(feature = "avx2", feature = "avx512"),
    target_arch = "x86_64",
    target_pointer_width = "64"
))]
macro_rules! x86_kernel {
    ($isa:tt) => {
        pub(super) struct Kernel(());

        impl Kernel {
            pub(super) fn detect() -> Option<Self> {
                is_x86_feature_detected!($isa).then_some(Self(()))
            }

            pub(super) fn scan(
                &self,
                batch: &ShortInfixBatch,
                target: &[u8],
                k: usize,
                visit: impl FnMut(usize, usize, usize) -> ControlFlow<()>,
            ) -> ControlFlow<()> {
                // SAFETY: only detect constructs self, after checking CPU and OS.
                unsafe {
                    match &batch.masks {
                        Masks::Narrow(t) => narrow(batch, t, target, k, visit),
                        Masks::Wide(t) => wide(batch, t, target, k, visit),
                    }
                }
            }
        }
    };
}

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

#[cfg(all(
    any(feature = "avx2", feature = "avx512"),
    target_arch = "x86_64",
    target_pointer_width = "64"
))]
impl ShortInfixBatch {
    #[inline(always)]
    fn begin_group<const N: usize>(
        &self,
        group: usize,
        k: usize,
        visit: &mut impl FnMut(usize, usize, usize) -> ControlFlow<()>,
    ) -> ControlFlow<(), (usize, usize)> {
        count!(attempts: 1);
        let start = group * N;
        let used = (self.count - start).min(N);
        if k >= self.width {
            for index in start..start + used {
                visit(index, 0, self.width)?;
            }
        }
        ControlFlow::Continue((start, used))
    }
}

#[cfg(all(
    any(feature = "avx2", feature = "avx512"),
    target_arch = "x86_64",
    target_pointer_width = "64"
))]
#[inline(always)]
fn visit_hits<W: Copy + Into<u64>>(
    mut hits: u32,
    active: u32,
    scores: &[W],
    start: usize,
    end: usize,
    visit: &mut impl FnMut(usize, usize, usize) -> ControlFlow<()>,
) -> ControlFlow<()> {
    // A permissive cutoff or repetitive text can make every query hit.
    // Walk contiguous scores instead of decoding one bit per callback.
    if hits == active {
        for (lane, &score) in scores[..active.trailing_ones() as usize].iter().enumerate() {
            visit(start + lane, end, score.into() as usize)?;
        }
        return ControlFlow::Continue(());
    }
    while hits != 0 {
        let lane = hits.trailing_zeros() as usize;
        visit(start + lane, end, scores[lane].into() as usize)?;
        hits &= hits - 1;
    }
    ControlFlow::Continue(())
}

mod overhang;
pub use overhang::ShortOverhang;

// Keep each lane's entire Myers state in its native word width. Independent
// updates and a minimum reduction let LLVM vectorize the fixed-size loop;
// inspect individual scores only when some lane met the cutoff.
#[cfg(not(all(feature = "neon", target_arch = "aarch64", target_feature = "neon")))]
macro_rules! scan {
    ($name:ident, $word:ty, $n:expr) => {
        impl ShortInfixBatch {
            fn $name(
                &self,
                masks: &[[$word; $n]],
                target: &[u8],
                k: usize,
                mut visit: impl FnMut(usize, usize, usize) -> ControlFlow<()>,
            ) -> ControlFlow<()> {
                let initial = self.width as $word;
                let shift = self.width as u32 - 1;
                let k = k.min(self.width) as $word;
                for (group, table) in masks.chunks_exact(self.rows).enumerate() {
                    count!(attempts: 1);
                    let base = group * $n;
                    let used = (self.count - base).min($n);
                    if k == initial {
                        for index in base..base + used {
                            visit(index, 0, self.width)?;
                        }
                    }
                    let mut pv = [<$word>::MAX; $n];
                    let mut mv = [0 as $word; $n];
                    let mut scores = [initial; $n];
                    for (at, &byte) in target.iter().enumerate() {
                        count!(columns: 1, words: $n);
                        let eq = &table[self.indices[byte as usize] as usize];
                        let mut min = <$word>::MAX;
                        for j in 0..$n {
                            let (ph, mh) = advance_lane!(pv[j], mv[j], eq[j]);
                            scores[j] = scores[j] + ((ph >> shift) & 1) - ((mh >> shift) & 1);
                            min = min.min(scores[j]);
                        }
                        if min <= k {
                            for (j, &score) in scores[..used].iter().enumerate() {
                                if score <= k {
                                    visit(base + j, at + 1, score as usize)?;
                                }
                            }
                        }
                    }
                }
                ControlFlow::Continue(())
            }
        }
    };
}

#[cfg(not(all(feature = "neon", target_arch = "aarch64", target_feature = "neon")))]
scan!(scan_narrow, u32, NARROW);
#[cfg(not(all(feature = "neon", target_arch = "aarch64", target_feature = "neon")))]
scan!(scan_wide, u64, WIDE);
