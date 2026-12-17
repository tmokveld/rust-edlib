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
    #[cfg(all(
        any(feature = "avx2", feature = "avx512"),
        target_arch = "x86_64",
        target_pointer_width = "64"
    ))]
    x86: Option<X86>,
}

// One contiguous table per group, with one 64-byte row per target symbol
// in the compact alphabet. Only the final group can have unused lanes.
const NARROW: usize = 16;
const WIDE: usize = 8;

enum Masks {
    #[cfg(any(
        all(feature = "neon", target_arch = "aarch64", target_feature = "neon"),
        all(
            any(feature = "avx2", feature = "avx512"),
            target_arch = "x86_64",
            target_pointer_width = "64"
        )
    ))]
    Byte(Vec<[u8; 64]>),
    #[cfg(any(
        all(feature = "neon", target_arch = "aarch64", target_feature = "neon"),
        all(
            any(feature = "avx2", feature = "avx512"),
            target_arch = "x86_64",
            target_pointer_width = "64"
        )
    ))]
    Half(Vec<[u16; 32]>),
    Narrow(Vec<[u32; NARROW]>),
    Wide(Vec<[u64; WIDE]>),
}

// Narrow only when doing so saves at least one vector.
#[cfg(any(
    all(feature = "neon", target_arch = "aarch64", target_feature = "neon"),
    all(
        any(feature = "avx2", feature = "avx512"),
        target_arch = "x86_64",
        target_pointer_width = "64"
    )
))]
fn packed_width(width: usize, count: usize, lanes32: usize) -> usize {
    match width {
        1..=8 if count > 2 * lanes32 => 8,
        1..=16 if count > lanes32 => 16,
        1..=32 => 32,
        _ => 64,
    }
}

// Keep the hot literal loop separate from allocation, four-way lane selection
// and the optional equality walk. Inlining it into preparation slowed down
// short batches on both EPYC and Xeon.
#[inline(never)]
fn pack_literals<W, const N: usize>(masks: &mut [[W; N]], layout: &ProfileLayout, queries: &[&[u8]])
where
    W: Copy + From<u8> + BitOrAssign + Shl<usize, Output = W>,
{
    // One table per group. Keep its base and a running bit instead of
    // computing a group offset and a variable shift for every byte.
    for (index, group) in queries.chunks(N).enumerate() {
        let start = index * layout.rows;
        let table = &mut masks[start..start + layout.rows];
        for (lane, query) in group.iter().enumerate() {
            let mut bit = W::from(1);
            for &byte in *query {
                table[layout.indices[byte as usize] as usize][lane] |= bit;
                bit = bit << 1;
            }
        }
    }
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
    pack_literals(&mut masks, layout, queries);
    if layout.extend {
        kernel::extra_matches(
            queries.iter().copied().map(Sequence::new),
            pairs,
            |index, bit, symbol| {
                let row = index / N * layout.rows + layout.indices[symbol] as usize;
                masks[row][index % N] |= W::from(1) << bit;
            },
        );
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
        // Select the kernel before packing: a batch owns just one compact
        // table, even when both x86 backends are compiled in.
        let word = width;
        #[cfg(all(feature = "neon", target_arch = "aarch64", target_feature = "neon"))]
        let word = packed_width(word, queries.len(), 4);
        #[cfg(all(
            any(feature = "avx2", feature = "avx512"),
            target_arch = "x86_64",
            target_pointer_width = "64"
        ))]
        let (x86, word) = X86::select(word, queries.len());
        let masks = match word {
            #[cfg(any(
                all(feature = "neon", target_arch = "aarch64", target_feature = "neon"),
                all(
                    any(feature = "avx2", feature = "avx512"),
                    target_arch = "x86_64",
                    target_pointer_width = "64"
                )
            ))]
            8 => Masks::Byte(pack(&layout, queries, pairs)?),
            #[cfg(any(
                all(feature = "neon", target_arch = "aarch64", target_feature = "neon"),
                all(
                    any(feature = "avx2", feature = "avx512"),
                    target_arch = "x86_64",
                    target_pointer_width = "64"
                )
            ))]
            16 => Masks::Half(pack(&layout, queries, pairs)?),
            1..=32 => Masks::Narrow(pack(&layout, queries, pairs)?),
            _ => Masks::Wide(pack(&layout, queries, pairs)?),
        };
        Some(Self {
            width,
            count: queries.len(),
            indices: layout.indices,
            rows: layout.rows,
            masks,
            #[cfg(all(
                any(feature = "avx2", feature = "avx512"),
                target_arch = "x86_64",
                target_pointer_width = "64"
            ))]
            x86,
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
        if let Some(kernel) = &self.x86 {
            return Ok(kernel.scan::<false>(self, target, k, Ends::Infix, visit));
        }
        #[cfg(all(feature = "neon", target_arch = "aarch64", target_feature = "neon"))]
        return Ok(neon::scan(self, target, k, Ends::Infix, visit));

        #[cfg(not(all(feature = "neon", target_arch = "aarch64", target_feature = "neon")))]
        Ok(match &self.masks {
            Masks::Narrow(masks) => self.scan_narrow(masks, target, k, visit),
            Masks::Wide(masks) => self.scan_wide(masks, target, k, visit),
            #[cfg(all(
                any(feature = "avx2", feature = "avx512"),
                target_arch = "x86_64",
                target_pointer_width = "64"
            ))]
            _ => unreachable!("compact lanes always have an x86 kernel"),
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
            #[cfg(any(
                all(feature = "neon", target_arch = "aarch64", target_feature = "neon"),
                all(
                    any(feature = "avx2", feature = "avx512"),
                    target_arch = "x86_64",
                    target_pointer_width = "64"
                )
            ))]
            Masks::Byte(masks) => self.single(masks, index, target, k, visit),
            #[cfg(any(
                all(feature = "neon", target_arch = "aarch64", target_feature = "neon"),
                all(
                    any(feature = "avx2", feature = "avx512"),
                    target_arch = "x86_64",
                    target_pointer_width = "64"
                )
            ))]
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

#[derive(Clone, Copy)]
struct Suffix {
    n: usize,
    limit: usize,
    ceiling: usize,
}

struct SuffixStep {
    ceiling: usize,
    shift: usize,
    end: usize,
    penalty: usize,
}

impl Suffix {
    // Before virtual end r, we have already undone r - 1 vertical deltas.
    // The positive bits encode independently rounded penalty increments.
    // suffix_bounds guarantees limit < width and penalty <= k throughout.
    #[inline(always)]
    fn steps(self, width: usize, positive: u64) -> impl Iterator<Item = SuffixStep> {
        let mut penalty = 0;
        (1..=self.limit).map(move |r| {
            penalty += ((positive >> (r - 1)) & 1) as usize;
            SuffixStep {
                ceiling: self.ceiling - (r - 1),
                shift: width - r,
                end: self.n + r,
                penalty,
            }
        })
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

#[cfg(any(
    all(feature = "neon", target_arch = "aarch64", target_feature = "neon"),
    all(
        any(feature = "avx2", feature = "avx512"),
        target_arch = "x86_64",
        target_pointer_width = "64"
    )
))]
#[derive(Clone, Copy)]
enum Ends {
    Infix,
    Prefix {
        positive: u64,
        score: usize,
    },
    Suffix {
        positive: u64,
        score: usize,
        bounds: Suffix,
    },
}

#[cfg(any(
    all(feature = "neon", target_arch = "aarch64", target_feature = "neon"),
    all(
        any(feature = "avx2", feature = "avx512"),
        target_arch = "x86_64",
        target_pointer_width = "64"
    )
))]
struct Scan<'a> {
    batch: &'a ShortInfixBatch,
    text: &'a [u8],
    k: usize,
    ends: Ends,
}

#[cfg(any(
    all(feature = "neon", target_arch = "aarch64", target_feature = "neon"),
    all(
        any(feature = "avx2", feature = "avx512"),
        target_arch = "x86_64",
        target_pointer_width = "64"
    )
))]
impl Scan<'_> {
    #[inline(always)]
    fn initial(&self) -> (u64, usize) {
        match self.ends {
            Ends::Infix => (u64::MAX, self.batch.width),
            // A suffix restarted inside the target has no left discount.
            Ends::Suffix { bounds, .. } if self.text.len() < bounds.n => {
                (u64::MAX, self.batch.width)
            }
            Ends::Prefix { positive, score }
            | Ends::Suffix {
                positive, score, ..
            } => (positive, score),
        }
    }

    #[inline(always)]
    fn suffix_steps(&self) -> impl Iterator<Item = SuffixStep> {
        let Ends::Suffix {
            positive, bounds, ..
        } = self.ends
        else {
            unreachable!()
        };
        bounds.steps(self.batch.width, positive)
    }

    #[cfg(any(
        all(target_arch = "aarch64", feature = "neon-audit"),
        all(
            target_arch = "x86_64",
            any(feature = "avx2-audit", feature = "avx512-audit")
        )
    ))]
    fn role(&self) -> &'static str {
        match self.ends {
            Ends::Infix => "batch",
            Ends::Prefix { .. } => "prefix",
            Ends::Suffix { .. } => "suffix",
        }
    }
}

// Only detect can construct a token. Keep its feature checks and all calls
// to target-feature functions inside the corresponding ISA module.
#[cfg(all(
    any(feature = "avx2", feature = "avx512"),
    target_arch = "x86_64",
    target_pointer_width = "64"
))]
macro_rules! x86_kernel {
    ($isa:tt, $compact:expr) => {
        pub(super) struct Kernel {
            compact: bool,
        }

        impl Kernel {
            pub(super) fn detect() -> Option<Self> {
                if !is_x86_feature_detected!($isa) {
                    return None;
                }
                Some(Self { compact: $compact })
            }

            pub(super) fn compact(&self) -> bool {
                self.compact
            }

            pub(super) fn scan<const SUFFIX: bool>(
                &self,
                scan: &Scan<'_>,
                visit: impl FnMut(usize, usize, usize) -> ControlFlow<()>,
            ) -> ControlFlow<()> {
                // SAFETY: detect checked CPU and OS support for this ISA. Byte
                // and halfword lanes additionally require BW on AVX-512.
                unsafe {
                    match &scan.batch.masks {
                        Masks::Byte(t) if self.compact() => byte::<SUFFIX>(scan, t, visit),
                        Masks::Half(t) if self.compact() => half::<SUFFIX>(scan, t, visit),
                        Masks::Narrow(t) => narrow::<SUFFIX>(scan, t, visit),
                        Masks::Wide(t) => wide::<SUFFIX>(scan, t, visit),
                        _ => unreachable!("compact masks require a compatible kernel"),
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
enum X86 {
    #[cfg(feature = "avx2")]
    Avx2(avx2::Kernel),
    #[cfg(feature = "avx512")]
    Avx512(avx512::Kernel),
}

#[cfg(all(
    any(feature = "avx2", feature = "avx512"),
    target_arch = "x86_64",
    target_pointer_width = "64"
))]
impl X86 {
    fn select(width: usize, count: usize) -> (Option<Self>, usize) {
        let ordinary = if width <= 32 { 32 } else { 64 };
        if count == 1 {
            return (None, ordinary);
        }
        #[cfg(feature = "avx2")]
        let ymm = avx2::Kernel::detect();
        #[cfg(feature = "avx512")]
        let zmm = avx512::Kernel::detect();
        // Prefer a ZMM when it replaces two occupied YMM halves. Without
        // BW a ZMM row holds just 16 short queries. Beyond that, packed
        // AVX2 uses fewer independent passes over the target (32 or 64
        // queries per row), including when a later lane stops the scan.
        #[cfg(all(feature = "avx2", feature = "avx512"))]
        let zmm = zmm.filter(|kernel| {
            if ymm.is_none() {
                return true;
            }
            let lanes = match width {
                1..=8 if kernel.compact() => 64,
                1..=16 if kernel.compact() => 32,
                1..=16 if count > NARROW => return false,
                1..=32 => NARROW,
                _ => WIDE,
            };
            count > lanes / 2
        });
        #[cfg(feature = "avx512")]
        if let Some(kernel) = zmm {
            let word = if kernel.compact() {
                packed_width(width, count, 16)
            } else {
                ordinary
            };
            return (Some(Self::Avx512(kernel)), word);
        }
        #[cfg(feature = "avx2")]
        if let Some(kernel) = ymm {
            return (Some(Self::Avx2(kernel)), packed_width(width, count, 8));
        }
        (None, ordinary)
    }

    #[inline(always)]
    fn scan<const SUFFIX: bool>(
        &self,
        batch: &ShortInfixBatch,
        text: &[u8],
        k: usize,
        ends: Ends,
        visit: impl FnMut(usize, usize, usize) -> ControlFlow<()>,
    ) -> ControlFlow<()> {
        let scan = Scan {
            batch,
            text,
            k: k.min(batch.width),
            ends,
        };
        match self {
            #[cfg(feature = "avx2")]
            Self::Avx2(kernel) => kernel.scan::<SUFFIX>(&scan, visit),
            #[cfg(feature = "avx512")]
            Self::Avx512(kernel) => kernel.scan::<SUFFIX>(&scan, visit),
        }
    }
}

#[cfg(all(
    any(feature = "avx2", feature = "avx512"),
    target_arch = "x86_64",
    target_pointer_width = "64"
))]
impl Scan<'_> {
    #[inline(always)]
    fn begin_group<const N: usize>(
        &self,
        group: usize,
        visit: &mut impl FnMut(usize, usize, usize) -> ControlFlow<()>,
    ) -> ControlFlow<(), (usize, usize, u64)> {
        count!(attempts: 1);
        let start = group * N;
        let used = (self.batch.count - start).min(N);
        if matches!(self.ends, Ends::Infix) && self.k == self.batch.width {
            for index in start..start + used {
                visit(index, 0, self.k)?;
            }
        }
        // Every packed group has at least one live lane, possibly all 64.
        let active = u64::MAX >> (u64::BITS as usize - used);
        ControlFlow::Continue((start, used, active))
    }
}

#[cfg(any(
    all(feature = "neon", target_arch = "aarch64", target_feature = "neon"),
    all(
        any(feature = "avx2", feature = "avx512"),
        target_arch = "x86_64",
        target_pointer_width = "64"
    )
))]
#[inline(always)]
fn visit_hits<W: Copy + Into<u64>>(
    mut hits: u64,
    active: u64,
    scores: &[W],
    start: usize,
    end: usize,
    penalty: usize,
    visit: &mut impl FnMut(usize, usize, usize) -> ControlFlow<()>,
) -> ControlFlow<()> {
    // A permissive cutoff or repetitive text can make every query hit.
    // Walk contiguous scores instead of decoding one bit per callback.
    if hits == active {
        for (lane, &score) in scores[..active.trailing_ones() as usize].iter().enumerate() {
            visit(start + lane, end, score.into() as usize + penalty)?;
        }
        return ControlFlow::Continue(());
    }
    while hits != 0 {
        let lane = hits.trailing_zeros() as usize;
        visit(start + lane, end, scores[lane].into() as usize + penalty)?;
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
