//! Owned alignment results and borrowed configuration.

use crate::kernel::{self, Profile, Sequence};
use crate::myers;
use crate::search::{Budget, anchored_extent};
use std::{fmt, ops::Range};

mod batch;
pub(crate) mod global;
mod incremental;
mod infix;
mod stats;
pub use batch::{ShortInfixBatch, ShortOverhang};
pub use global::GlobalProbe;
pub use incremental::{IncrementalGlobal, IncrementalGlobalState};
pub use infix::InfixQuery;
pub use stats::AlignmentStats;

/// Which target gaps are free.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AlignmentMode {
    /// Align the entire query to the entire target (NW).
    #[default]
    Global,
    /// Align the query to a target prefix; trailing target gaps are free (SHW).
    Prefix,
    /// Align the query anywhere in the target; both target flanks are free (HW).
    Infix,
    /// Align the query to a target suffix; leading target gaps are free.
    /// The only end is the target length, and ties choose the earliest start.
    Suffix,
}

/// More detailed tasks require more computation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AlignmentTask {
    /// Compute distance and every reported optimal end location.
    #[default]
    Distance,
    /// Also compute the corresponding start locations.
    Locations,
    /// Also compute one optimal path for the first reported span.
    Path,
}

/// A symmetric additional byte equality. Equalities are not transitively closed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EqualityPair {
    pub(crate) first: u8,
    pub(crate) second: u8,
}

impl EqualityPair {
    /// Declare two bytes equal in either order.
    pub const fn new(first: u8, second: u8) -> Self {
        Self { first, second }
    }
    /// First byte in the pair.
    pub const fn first(self) -> u8 {
        self.first
    }
    /// Second byte in the pair.
    pub const fn second(self) -> u8 {
        self.second
    }
}

/// Borrowed configuration reusable across independent alignments.
#[derive(Clone, Copy, Debug, Default)]
pub struct AlignConfig<'a> {
    /// Alignment mode; defaults to global.
    pub mode: AlignmentMode,
    /// Requested result detail; defaults to distance and end locations.
    pub task: AlignmentTask,
    /// Inclusive distance bound; `None` uses adaptive band expansion.
    pub max_distance: Option<usize>,
    /// Symmetric, reflexive, non-transitive extensions of byte equality.
    pub additional_equalities: &'a [EqualityPair],
}

/// Invalid request, distinct from a successful bounded search without a match.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AlignError {
    /// Dimensions or signed band arithmetic cannot fit, or a required
    /// fallible buffer reservation failed.
    InputTooLong,
}

impl fmt::Display for AlignError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(
            "alignment dimensions, band arithmetic, or required storage exceed available limits",
        )
    }
}

impl std::error::Error for AlignError {}

fn check_lengths(m: usize, n: usize) -> Result<(), AlignError> {
    // Band expressions combine the two dimensions, the bound, and word padding.
    m.checked_add(n)
        .and_then(|x| x.checked_add(m.max(n)))
        .and_then(|x| x.checked_add(128))
        .filter(|&x| x <= isize::MAX as usize)
        .ok_or(AlignError::InputTooLong)?;
    Ok(())
}

// Only the pinned window participates in signed band arithmetic. Fixed
// outputs and actual ties never require a hypothetical n+1 element buffer.
fn checked_extent(mode: AlignmentMode, m: usize, n: usize, k: usize) -> Result<usize, AlignError> {
    let extent = match mode {
        AlignmentMode::Prefix | AlignmentMode::Suffix => anchored_extent(m, n, k),
        AlignmentMode::Global | AlignmentMode::Infix => n,
    };
    check_lengths(m, extent)?;
    Ok(extent)
}

#[test]
fn long_flanks_and_fixed_outputs_need_no_target_sized_endpoint_buffer() {
    // Model an addressable slice larger than the largest Vec<isize>.
    // These dimensions exercise the same checks on 32- and 64-bit hosts.
    let n = isize::MAX as usize / size_of::<isize>() + 1;
    assert_eq!(checked_extent(AlignmentMode::Global, 1, n, n), Ok(n));
    for mode in [AlignmentMode::Prefix, AlignmentMode::Suffix] {
        assert_eq!(checked_extent(mode, 64, isize::MAX as usize, 1), Ok(65));
    }
    assert_eq!(
        checked_extent(AlignmentMode::Infix, 64, isize::MAX as usize, 1),
        Err(AlignError::InputTooLong)
    );
}

// Use exclusive offsets throughout search. Only the public endpoint buffer
// uses signed inclusive ends, with -1 denoting the empty prefix.
pub(crate) fn inclusive_end(offset: usize) -> isize {
    offset as isize - 1
}

fn end_offset(inclusive: isize) -> usize {
    (inclusive + 1) as usize
}

/// Exact global Levenshtein distance between two byte slices, without a bound.
/// Computes only the score, not locations or an edit path.
///
/// ```
/// assert_eq!(rust_edlib::distance(b"ACGT", b"AGGGA")?, 3);
/// # Ok::<(), rust_edlib::AlignError>(())
/// ```
pub fn distance(query: &[u8], target: &[u8]) -> Result<usize, AlignError> {
    global::distance(query, target, None)
}

/// Exact global [`distance`] using an initial estimate of the total edit
/// distance, including the mandatory length difference. The hint is not a
/// cutoff: if a narrow search misses, the search widens until it finds the
/// exact score. Hints outside the feasible score range are clamped.
/// Computes only the score, not locations or an edit path.
///
/// # Errors
/// Returns [`AlignError::InputTooLong`] if the required dimensions or buffers
/// cannot be accommodated.
///
/// ```
/// assert_eq!(rust_edlib::distance_with_hint(b"ACGT", b"AGGGA", 1)?, 3);
/// # Ok::<(), rust_edlib::AlignError>(())
/// ```
pub fn distance_with_hint(query: &[u8], target: &[u8], hint: usize) -> Result<usize, AlignError> {
    #[cfg(edlib_counters)]
    crate::counters::record(|work| work.hint = Some(hint));
    global::distance(query, target, Some(hint))
}

/// Exact global [`distance`] up to the inclusive cutoff `k`, without collecting
/// locations or an edit path. Returns `Ok(None)` if the distance exceeds `k`.
///
/// # Errors
/// Returns [`AlignError::InputTooLong`] if the required dimensions or buffers
/// cannot be accommodated.
///
/// ```
/// use rust_edlib::distance_at_most;
///
/// assert_eq!(distance_at_most(b"ACGT", b"AGGGA", 3)?, Some(3));
/// assert_eq!(distance_at_most(b"ACGT", b"AGGGA", 2)?, None);
/// # Ok::<(), rust_edlib::AlignError>(())
/// ```
pub fn distance_at_most(
    query: &[u8],
    target: &[u8],
    k: usize,
) -> Result<Option<usize>, AlignError> {
    global::distance_at_most(query, target, k, &mut kernel::Fresh)
}

/// Exact Levenshtein distance from the entire `query` to the best prefix of
/// `target`, including its empty prefix. The trailing target bytes are free.
/// Computes only the score, not locations or an edit path.
///
/// # Errors
/// Returns [`AlignError::InputTooLong`] if the search dimensions or required
/// buffers cannot be accommodated.
///
/// ```
/// assert_eq!(rust_edlib::prefix_distance(b"AC", b"ACTG")?, 0);
/// assert_eq!(rust_edlib::prefix_distance(b"ACTG", b"AC")?, 2);
/// # Ok::<(), rust_edlib::AlignError>(())
/// ```
pub fn prefix_distance(query: &[u8], target: &[u8]) -> Result<usize, AlignError> {
    Ok(prefix_distance_at_most(query, target, query.len())?
        .expect("the empty prefix is within the query-length bound"))
}

/// Exact [`prefix_distance`] up to the inclusive cutoff `k`, without collecting
/// endpoints or a path. Returns `Ok(None)` if even the best prefix costs more.
///
/// # Errors
/// Returns [`AlignError::InputTooLong`] if the required dimensions or buffers
/// cannot be accommodated.
///
/// ```
/// assert_eq!(rust_edlib::prefix_distance_at_most(b"ACG", b"ATGCA", 1)?, Some(1));
/// # Ok::<(), rust_edlib::AlignError>(())
/// ```
pub fn prefix_distance_at_most(
    query: &[u8],
    target: &[u8],
    k: usize,
) -> Result<Option<usize>, AlignError> {
    anchored_distance::<false>(query, target, k, &mut kernel::Fresh)
}

/// Exact Levenshtein distance from the entire `query` to the best suffix of
/// `target`, including its empty suffix. The leading target bytes are free.
/// Computes only the score, not locations or an edit path.
///
/// # Errors
/// Returns [`AlignError::InputTooLong`] if the search dimensions or required
/// buffers cannot be accommodated.
///
/// ```
/// assert_eq!(rust_edlib::suffix_distance(b"TG", b"ACTG")?, 0);
/// # Ok::<(), rust_edlib::AlignError>(())
/// ```
pub fn suffix_distance(query: &[u8], target: &[u8]) -> Result<usize, AlignError> {
    Ok(suffix_distance_at_most(query, target, query.len())?
        .expect("the empty suffix is within the query-length bound"))
}

/// Exact [`suffix_distance`] up to the inclusive cutoff `k`, without collecting
/// endpoints or a path. Returns `Ok(None)` if even the best suffix costs more.
///
/// # Errors
/// Returns [`AlignError::InputTooLong`] if the required dimensions or buffers
/// cannot be accommodated.
///
/// ```
/// assert_eq!(rust_edlib::suffix_distance_at_most(b"ACG", b"TTATG", 0)?, None);
/// # Ok::<(), rust_edlib::AlignError>(())
/// ```
pub fn suffix_distance_at_most(
    query: &[u8],
    target: &[u8],
    k: usize,
) -> Result<Option<usize>, AlignError> {
    anchored_distance::<true>(query, target, k, &mut kernel::Fresh)
}

impl kernel::Scratch {
    pub(crate) fn infix(
        &mut self,
        query: &[u8],
        target: &[u8],
        k: usize,
    ) -> Result<Option<usize>, AlignError> {
        infix::score(query, target, k, None, self)
    }

    pub(crate) fn anchored<const REVERSE: bool>(
        &mut self,
        query: &[u8],
        target: &[u8],
        k: usize,
    ) -> Result<Option<usize>, AlignError> {
        anchored_distance::<REVERSE>(query, target, k, self)
    }
}

fn anchored_distance<const REVERSE: bool>(
    query: &[u8],
    target: &[u8],
    k: usize,
    work: &mut impl kernel::Workspace,
) -> Result<Option<usize>, AlignError> {
    let budget = Budget::semiglobal(query.len(), target.len(), Some(k));
    if budget.impossible() {
        return Ok(None);
    }
    if budget.gap_only() {
        // No shorter prefix or suffix can fit this cutoff.
        return global::distance_at_most(query, target, k, work);
    }
    let shared = if REVERSE {
        query
            .iter()
            .rev()
            .zip(target.iter().rev())
            .take_while(|(a, b)| a == b)
            .count()
    } else {
        query.iter().zip(target).take_while(|(a, b)| a == b).count()
    };
    let m = query.len() - shared;
    let n = target.len() - shared;
    if m == 0 || n == 0 {
        return Ok(Some(m));
    }
    if k == 0 {
        return Ok(None); // The first remaining bytes at the pinned end differ.
    }
    let budget = Budget::semiglobal(m, n, Some(k));
    let extent = anchored_extent(m, n, budget.ceiling());
    let (query, target) = if REVERSE {
        (&query[..m], &target[n - extent..n])
    } else {
        (&query[shared..], &target[shared..shared + extent])
    };
    // Both slices are nonempty and their first bytes in traversal order differ.
    myers::distance::<REVERSE>(query, target, budget, work)
}

/// Minimum Levenshtein distance from the entire `query` to any contiguous
/// substring of `target`, including the empty substring. Both target flanks
/// are free; bytes match only when equal.
///
/// Unlike [`align`] with [`AlignmentTask::Distance`], this search does not
/// collect endpoints. It stops at the first exact match.
/// For many targets with the same query, see [`InfixQuery`].
///
/// # Errors
/// Returns [`AlignError::InputTooLong`] if the required dimensions or buffers
/// cannot be accommodated.
///
/// ```
/// assert_eq!(rust_edlib::infix_distance(b"AC", b"TACGAC")?, 0);
/// assert_eq!(rust_edlib::infix_distance(b"AC", b"")?, 2);
/// # Ok::<(), rust_edlib::AlignError>(())
/// ```
pub fn infix_distance(query: &[u8], target: &[u8]) -> Result<usize, AlignError> {
    Ok(infix_distance_at_most(query, target, query.len())?
        .expect("the empty substring is within the query-length bound"))
}

/// Exact [`infix_distance`] up to the inclusive cutoff `k`. Returns `Ok(Some(d))`
/// for the minimum score `d` if it is within the cutoff, or `Ok(None)` otherwise.
/// A zero cutoff searches for an exact byte substring without building a Myers profile.
///
/// # Errors
/// Returns [`AlignError::InputTooLong`] if the required dimensions or buffers
/// cannot be accommodated.
///
/// ```
/// use rust_edlib::infix_distance_at_most;
///
/// assert_eq!(infix_distance_at_most(b"ab", b"ax---ab", 1)?, Some(0));
/// assert_eq!(infix_distance_at_most(b"ab", b"ax", 0)?, None);
/// # Ok::<(), rust_edlib::AlignError>(())
/// ```
pub fn infix_distance_at_most(
    query: &[u8],
    target: &[u8],
    k: usize,
) -> Result<Option<usize>, AlignError> {
    infix::score(query, target, k, None, &mut kernel::Fresh)
}

/// Compute just the minimum edit count, with the same options as [`align_runs`].
///
/// The cutoff is inclusive. Returns `Ok(None)` on a miss. Unlike [`align`]
/// with [`AlignmentTask::Distance`], this never collects tied ends.
///
/// # Errors
/// Returns [`AlignError::InputTooLong`] if dimensions or storage exceed available limits.
///
/// ```
/// use rust_edlib::{AlignmentMode, EqualityPair, score};
///
/// let pairs = [EqualityPair::new(b'N', b'C')];
/// assert_eq!(score(b"AC", b"ANT", AlignmentMode::Prefix, Some(0), &pairs)?, Some(0));
/// assert_eq!(score(b"AC", b"ANT", AlignmentMode::Global, Some(0), &pairs)?, None);
/// # Ok::<(), rust_edlib::AlignError>(())
/// ```
pub fn score(
    query: &[u8],
    target: &[u8],
    mode: AlignmentMode,
    max_distance: Option<usize>,
    additional_equalities: &[EqualityPair],
) -> Result<Option<usize>, AlignError> {
    let (m, n) = (query.len(), target.len());
    if additional_equalities.is_empty() {
        let k = max_distance.unwrap_or(m);
        return match mode {
            AlignmentMode::Global => match max_distance {
                Some(k) => distance_at_most(query, target, k),
                None => distance(query, target).map(Some),
            },
            AlignmentMode::Prefix => prefix_distance_at_most(query, target, k),
            AlignmentMode::Suffix => suffix_distance_at_most(query, target, k),
            AlignmentMode::Infix => infix_distance_at_most(query, target, k),
        };
    }

    let (budget, _) = checked_budget(mode, m, n, max_distance)?;
    if budget.impossible() {
        return Ok(None);
    }
    if m == 0 || n == 0 {
        return Ok(Some(budget.upper));
    }
    if mode == AlignmentMode::Global || budget.gap_only() {
        // A gap-only semiglobal hit must consume the entire target.
        return global::score_with_equalities(query, target, budget, additional_equalities);
    }
    let suffix = mode == AlignmentMode::Suffix;
    let sequence = if suffix {
        Sequence::reversed(query)
    } else {
        Sequence::new(query)
    };
    let profile = Profile::new(sequence, additional_equalities)?;
    if mode == AlignmentMode::Infix {
        infix::score_profile(&profile, target, budget, None)
    } else {
        anchored_score(&profile, target, budget, suffix)
    }
}

fn checked_budget(
    mode: AlignmentMode,
    m: usize,
    n: usize,
    cutoff: Option<usize>,
) -> Result<(Budget, usize), AlignError> {
    let budget = if mode == AlignmentMode::Global {
        Budget::global(m, n, cutoff)
    } else {
        Budget::semiglobal(m, n, cutoff)
    };
    let extent = checked_extent(mode, m, n, budget.ceiling())?;
    Ok((budget, extent))
}

fn anchored_score(
    profile: &Profile,
    target: &[u8],
    budget: Budget,
    suffix: bool,
) -> Result<Option<usize>, AlignError> {
    let mut blocks = profile.scratch()?;
    Ok(budget.doubling(profile.len, |k| {
        let extent = anchored_extent(profile.len, target.len(), k);
        if suffix {
            let window = target.iter().rev().take(extent).copied();
            kernel::semiglobal(profile, window, k, false, &mut blocks)
        } else {
            let window = target[..extent].iter().copied();
            kernel::semiglobal(profile, window, k, false, &mut blocks)
        }
    }))
}

/// One optimal placement of the entire query, without an edit path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Location {
    /// Exact unit-cost Levenshtein distance to the reported substring.
    pub score: usize,
    /// Half-open byte range in the original target. May be empty.
    pub target: Range<usize>,
}

/// Find one optimal target range with the same options as [`score`].
///
/// Does not collect ties or build a path. The cutoff is inclusive; a miss is
/// `Ok(None)`. Suffix ties choose the longest suffix. With extra equalities,
/// prefix ties choose the longest prefix and infix ties use the first location
/// reported by [`align`]. Literal prefix and infix ties are not canonical.
///
/// # Errors
/// Returns [`AlignError::InputTooLong`] if dimensions or storage exceed available limits.
///
/// ```
/// use rust_edlib::{AlignmentMode, EqualityPair, locate};
///
/// let pairs = [EqualityPair::new(b'N', b'C')];
/// let hit = locate(b"AC", b"TANAN", AlignmentMode::Infix, Some(0), &pairs)?.unwrap();
/// assert_eq!((hit.score, hit.target), (0, 1..3));
/// # Ok::<(), rust_edlib::AlignError>(())
/// ```
pub fn locate(
    query: &[u8],
    target: &[u8],
    mode: AlignmentMode,
    max_distance: Option<usize>,
    additional_equalities: &[EqualityPair],
) -> Result<Option<Location>, AlignError> {
    // A positive gap-only cutoff forces the full target in every mode.
    if mode == AlignmentMode::Global
        || Budget::semiglobal(query.len(), target.len(), max_distance).gap_only()
    {
        let distance = score(
            query,
            target,
            AlignmentMode::Global,
            max_distance,
            additional_equalities,
        )?;
        return Ok(distance.map(|score| Location {
            score,
            target: 0..target.len(),
        }));
    }
    semiglobal_location(
        query,
        target,
        mode,
        max_distance,
        additional_equalities,
        Placement::Locate,
    )
}

/// Locates one optimal target substring without constructing a path or collecting
/// tied locations. Tied spans are not canonical.
///
/// # Errors
/// Returns [`AlignError::InputTooLong`] if required dimensions or buffers cannot be accommodated.
pub fn infix_locate(query: &[u8], target: &[u8]) -> Result<Location, AlignError> {
    Ok(infix_locate_at_most(query, target, query.len())?
        .expect("the empty substring is within the bound"))
}

/// Returns one optimal [`Location`] at or below the inclusive cutoff `k`.
/// `Ok(None)` means every target substring costs more.
///
/// # Errors
/// Returns [`AlignError::InputTooLong`] if required dimensions or buffers cannot be accommodated.
///
/// ```
/// let hit = rust_edlib::infix_locate_at_most(b"abc", b"__axc__", 1)?.unwrap();
/// assert_eq!((hit.score, hit.target), (1, 2..5));
/// assert_eq!(rust_edlib::infix_locate_at_most(b"abc", b"__axc__", 0)?, None);
/// # Ok::<(), rust_edlib::AlignError>(())
/// ```
pub fn infix_locate_at_most(
    query: &[u8],
    target: &[u8],
    k: usize,
) -> Result<Option<Location>, AlignError> {
    locate(query, target, AlignmentMode::Infix, Some(k), &[])
}

/// Locates one optimal prefix of `target` for the entire `query`, using literal
/// byte equality. The half-open span starts at zero and may be empty.
/// Does not construct a path or collect ties. Tied spans are not canonical.
///
/// # Errors
/// Returns [`AlignError::InputTooLong`] if required dimensions or buffers cannot be accommodated.
pub fn prefix_locate(query: &[u8], target: &[u8]) -> Result<Location, AlignError> {
    Ok(prefix_locate_at_most(query, target, query.len())?
        .expect("the empty prefix is within the bound"))
}

/// Returns one optimal prefix [`Location`] at or below the inclusive cutoff `k`.
/// `Ok(None)` means every target prefix costs more.
///
/// # Errors
/// Returns [`AlignError::InputTooLong`] if required dimensions or buffers cannot be accommodated.
pub fn prefix_locate_at_most(
    query: &[u8],
    target: &[u8],
    k: usize,
) -> Result<Option<Location>, AlignError> {
    locate(query, target, AlignmentMode::Prefix, Some(k), &[])
}

/// Locates one optimal suffix of `target` for the entire `query`, using literal
/// byte equality. The half-open span ends at `target.len()` and may be empty.
/// Does not construct a path or collect ties; it returns the longest optimal
/// suffix.
///
/// # Errors
/// Returns [`AlignError::InputTooLong`] if required dimensions or buffers cannot be accommodated.
pub fn suffix_locate(query: &[u8], target: &[u8]) -> Result<Location, AlignError> {
    Ok(suffix_locate_at_most(query, target, query.len())?
        .expect("the empty suffix is within the bound"))
}

/// Returns the longest optimal suffix [`Location`] at or below the inclusive
/// cutoff `k`. `Ok(None)` means every target suffix costs more.
///
/// # Errors
/// Returns [`AlignError::InputTooLong`] if required dimensions or buffers cannot be accommodated.
pub fn suffix_locate_at_most(
    query: &[u8],
    target: &[u8],
    k: usize,
) -> Result<Option<Location>, AlignError> {
    locate(query, target, AlignmentMode::Suffix, Some(k), &[])
}

/// Align arbitrary bytes without copying the inputs. The result borrows neither
/// inputs nor configuration. A bound exceeded is `Ok` with distance `None`.
///
/// Even [`AlignmentTask::Distance`] collects optimal ends. Use [`score`] for the
/// distance alone or [`locate`] for one optimal span without traceback.
///
/// [`AlignmentMode::Suffix`] reports only the end of `target`. Locations and
/// paths use the longest optimal suffix, in the original target coordinates.
/// An empty query uses the empty span at the end of `target`.
///
/// End locations are inclusive for binding compatibility; prefer `locations()`
/// and `end_offsets()`. In particular, inclusive end `-1` maps to offset zero.
///
/// ```
/// use rust_edlib::{align, AlignConfig, AlignmentTask, CigarFormat};
/// let config = AlignConfig { task: AlignmentTask::Path, ..Default::default() };
/// let result = align(b"ACGT", b"AGGT", &config)?;
/// assert_eq!(result.edit_distance(), Some(1));
/// assert_eq!(result.locations().unwrap().next(), Some(0..4));
/// assert_eq!(result.cigar(CigarFormat::Extended).unwrap().to_string(), "1=1X2=");
/// # Ok::<(), rust_edlib::AlignError>(())
/// ```
pub fn align(
    query: &[u8],
    target: &[u8],
    config: &AlignConfig<'_>,
) -> Result<Alignment, AlignError> {
    let (m, n) = (query.len(), target.len());
    let suffix = config.mode == AlignmentMode::Suffix;
    let (budget, extent) = checked_budget(config.mode, m, n, config.max_distance)?;
    let mut result = Alignment {
        distance: None,
        ends: Vec::new(),
        starts: None,
        path: None,
    };
    if budget.impossible() {
        return Ok(result);
    }
    if m == 0 || n == 0 {
        result.distance = Some(budget.upper);
        let empty_infix = m == 0 && config.mode == AlignmentMode::Infix;
        if empty_infix {
            result.ends = kernel::buffer(n + 1)?;
            result.ends.extend((0..=n).map(inclusive_end));
        } else {
            let end = if suffix || config.mode == AlignmentMode::Global {
                n
            } else {
                0
            };
            result.ends.push(inclusive_end(end));
        }
        if config.task != AlignmentTask::Distance {
            result.starts = Some(if empty_infix {
                let mut starts = kernel::buffer(n + 1)?;
                starts.extend(0..=n);
                starts
            } else if suffix {
                vec![n]
            } else {
                vec![0]
            });
        }
        if config.task == AlignmentTask::Path {
            let mut path = kernel::buffer(budget.upper)?;
            path.resize(
                budget.upper,
                if m == 0 {
                    EditOperation::Delete
                } else {
                    EditOperation::Insert
                },
            );
            result.path = Some(path);
        }
        return Ok(result);
    }

    // A literal gap-only semiglobal hit has exactly the same fixed span as
    // a global hit. Keep its original known-score traceback on that span.
    let global = config.mode == AlignmentMode::Global;
    let pairs = config.additional_equalities;
    if global || (pairs.is_empty() && budget.gap_only()) {
        result.distance = if global && config.task == AlignmentTask::Path {
            // Unit traceback has its own legacy tie rules. Do not trim or
            // swap the inputs as the literal score-only search can.
            crate::path::find_global(query, target, pairs, budget, 0, false)?.map(
                |(score, path)| {
                    result.path = Some(path);
                    score
                },
            )
        } else if pairs.is_empty() {
            match budget.cutoff {
                Some(k) => distance_at_most(query, target, k)?,
                None => Some(distance(query, target)?),
            }
        } else {
            global::score_with_equalities(query, target, budget, pairs)?
        };
        if let Some(score) = result.distance {
            result.ends.push(inclusive_end(n));
            if config.task != AlignmentTask::Distance {
                result.starts = Some(vec![0]);
            }
            if !global && config.task == AlignmentTask::Path {
                result.path = Some(crate::path::reconstruct(query, target, pairs, score, None)?);
            }
        }
        return Ok(result);
    }

    if suffix {
        let mut consumed = 0;
        result.distance = {
            let reverse = Profile::new(Sequence::reversed(query), pairs)?;
            if config.task == AlignmentTask::Distance {
                anchored_score(&reverse, target, budget, suffix)?
            } else {
                let mut blocks = reverse.scratch()?;
                budget.doubling(m, |k| {
                    let window = target.iter().rev().take(anchored_extent(m, n, k)).copied();
                    let (distance, len) = kernel::anchored_last(&reverse, window, k, &mut blocks)?;
                    consumed = len;
                    Some(distance)
                })
            }
        };
        if let Some(distance) = result.distance {
            result.ends.push(inclusive_end(n));
            if config.task != AlignmentTask::Distance {
                let start = n - consumed;
                result.starts = Some(vec![start]);
                if config.task == AlignmentTask::Path {
                    result.path = Some(crate::path::reconstruct(
                        query,
                        &target[start..],
                        config.additional_equalities,
                        distance,
                        None,
                    )?);
                }
            }
        }
        return Ok(result);
    }

    let profile = Profile::new(Sequence::new(query), config.additional_equalities)?;
    let mut blocks = profile.scratch()?;
    result.distance = budget
        .doubling(m, |k| {
            kernel::semiglobal_all(
                &profile,
                &target[..extent],
                k,
                config.mode == AlignmentMode::Infix,
                &mut result.ends,
                &mut blocks,
            )
            .transpose()
        })
        .transpose()?;
    let Some(distance) = result.distance else {
        return Ok(result);
    };
    if config.task == AlignmentTask::Distance {
        return Ok(result);
    }

    // Release unused masks before allocating starts or a reverse profile.
    let forward = (config.task == AlignmentTask::Path && needs_forward_profile(distance, pairs))
        .then_some(profile);
    let mut starts = kernel::buffer(result.ends.len())?;
    if config.mode != AlignmentMode::Infix {
        starts.resize(result.ends.len(), 0);
    } else if let Some(start) = infix::direct_start(m, distance) {
        starts.extend(result.end_offsets().map(start));
    } else if let [end] = result.ends[..] {
        starts.push(infix::start(
            query,
            &target[..end_offset(end)],
            pairs,
            distance,
            &mut blocks,
        )?);
    } else {
        infix::tied_starts(
            query,
            target,
            pairs,
            distance,
            &result.ends,
            &mut starts,
            &mut blocks,
        )?;
    }
    if config.task == AlignmentTask::Path {
        drop(blocks); // The search band is not needed for path reconstruction.
        let end = end_offset(result.ends[0]);
        result.path = Some(crate::path::reconstruct(
            query,
            &target[starts[0]..end],
            config.additional_equalities,
            distance,
            forward,
        )?);
    }
    result.starts = Some(starts);
    Ok(result)
}

/// Aligns the entire query to one optimal target span and returns forward,
/// coalesced runs. Does not collect all tied spans or build a unit-operation path.
///
/// The cutoff is inclusive; `Ok(None)` means no alignment meets it. For
/// [`AlignmentMode::Suffix`], ties choose the longest optimal suffix (an empty
/// query uses the empty span at the end). Other tied paths and spans are not
/// canonical.
///
/// # Errors
/// Returns [`AlignError::InputTooLong`] if the required dimensions or buffers
/// cannot be accommodated.
pub fn align_runs(
    query: &[u8],
    target: &[u8],
    mode: AlignmentMode,
    max_distance: Option<usize>,
    additional_equalities: &[EqualityPair],
) -> Result<Option<RunAlignment>, AlignError> {
    if mode == AlignmentMode::Global {
        if additional_equalities.is_empty() {
            return global::align_runs(query, target, max_distance);
        }
        let (m, n) = (query.len(), target.len());
        check_lengths(m, n)?;
        let budget = Budget::global(m, n, max_distance);
        if budget.impossible() {
            return Ok(None);
        }
        if m == 0 || n == 0 {
            let score = budget.upper;
            let runs = crate::path::reconstruct(query, target, additional_equalities, score, None)?;
            return Ok(Some(RunAlignment {
                score,
                target: 0..n,
                runs,
            }));
        }
        let hit = crate::path::find_global(query, target, additional_equalities, budget, 0, false)?;
        return Ok(hit.map(|(score, runs)| RunAlignment {
            score,
            target: 0..n,
            runs,
        }));
    }

    if additional_equalities.is_empty()
        && Budget::semiglobal(query.len(), target.len(), max_distance).gap_only()
    {
        return global::align_runs(query, target, max_distance);
    }

    let mut forward = None;
    // Literal placements agree in both policies. At k=1 no hit needs a
    // profile for traceback, so short infix queries can use stack masks.
    let placement = if max_distance == Some(1) && additional_equalities.is_empty() {
        Placement::Locate
    } else {
        Placement::Runs(&mut forward)
    };
    let Some(Location {
        score,
        target: span,
    }) = semiglobal_location(
        query,
        target,
        mode,
        max_distance,
        additional_equalities,
        placement,
    )?
    else {
        return Ok(None);
    };
    let runs = if score == 0 && !query.is_empty() {
        let mut runs = Vec::new();
        runs.try_reserve_exact(1)
            .map_err(|_| AlignError::InputTooLong)?;
        runs.push(Run {
            op: EditOperation::Match,
            len: query.len(),
        });
        runs
    } else {
        crate::path::reconstruct(
            query,
            &target[span.clone()],
            additional_equalities,
            score,
            forward,
        )?
    };
    Ok(Some(RunAlignment {
        score,
        target: span,
        runs,
    }))
}

// Exact paths need no comparisons; one literal edit needs only the input slices.
fn needs_forward_profile(distance: usize, pairs: &[EqualityPair]) -> bool {
    distance > 1 || (distance == 1 && !pairs.is_empty())
}

// Only traceback retains the forward profile. Keep its noncanonical tie
// selection independent of the location-only reporting conventions.
enum Placement<'a> {
    Locate,
    Runs(&'a mut Option<Profile>),
}

fn semiglobal_location(
    query: &[u8],
    target: &[u8],
    mode: AlignmentMode,
    max_distance: Option<usize>,
    additional_equalities: &[EqualityPair],
    placement: Placement<'_>,
) -> Result<Option<Location>, AlignError> {
    debug_assert_ne!(mode, AlignmentMode::Global);
    let (m, n) = (query.len(), target.len());
    let budget = Budget::semiglobal(m, n, max_distance);
    if budget.impossible() {
        return Ok(None);
    }
    let suffix = mode == AlignmentMode::Suffix;
    let infix = mode == AlignmentMode::Infix;
    if m == 0 || n == 0 {
        let end = if suffix { n } else { 0 };
        return Ok(Some(Location {
            score: m,
            target: end..end,
        }));
    }
    if additional_equalities.is_empty() && budget.cutoff == Some(0) {
        if infix {
            return Ok(infix::find_exact(query, target).map(|i| Location {
                score: 0,
                target: i..i + m,
            }));
        }
        let span = if suffix {
            target.ends_with(query).then(|| n - m..n)
        } else {
            target.starts_with(query).then_some(0..m)
        };
        return Ok(span.map(|target| Location { score: 0, target }));
    }
    checked_extent(mode, m, n, budget.ceiling())?;
    let locate = matches!(placement, Placement::Locate);
    let custom_location = locate && !additional_equalities.is_empty();
    let literal_infix = infix && additional_equalities.is_empty();
    if literal_infix && m > 1 && n >= m {
        // An exact prefix is already the first possible exact end.
        count!(exact_windows: 1, exact_verify_bytes: m);
        if target.starts_with(query) {
            return Ok(Some(Location {
                score: 0,
                target: 0..m,
            }));
        }
    }
    let mut blocks;
    let hit = if literal_infix && (m == 1 || (locate && m <= crate::word::WIDTH)) {
        blocks = Vec::new();
        infix::short_literal::<true>(query, target, budget)
    } else {
        let sequence = if suffix {
            Sequence::reversed(query)
        } else {
            Sequence::new(query)
        };
        let profile = Profile::new(sequence, additional_equalities)?;
        blocks = profile.scratch()?;
        let hit = budget.doubling(m, |k| {
            if suffix {
                let window = target.iter().rev().take(anchored_extent(m, n, k)).copied();
                kernel::anchored_last(&profile, window, k, &mut blocks)
            } else if literal_infix {
                infix::first_literal(query, target, &profile, k, &mut blocks)
            } else {
                let end = if infix { n } else { anchored_extent(m, n, k) };
                let window = target[..end].iter().copied();
                if !infix && custom_location {
                    kernel::anchored_last(&profile, window, k, &mut blocks)
                } else {
                    kernel::semiglobal_first(&profile, window, k, infix, 0, &mut blocks)
                }
            }
        });
        if let (Placement::Runs(slot), Some((score, end))) = (placement, hit)
            && !suffix
            && end != 0
            && needs_forward_profile(score, additional_equalities)
        {
            *slot = Some(profile);
        }
        hit
    };
    let Some((score, consumed)) = hit else {
        return Ok(None);
    };
    let span = if suffix {
        n - consumed..n
    } else if infix {
        // If every end ties, full query words omit the origin in Edlib
        // reports. Select the first reported end without collecting them.
        let consumed = if custom_location && consumed == 0 && !kernel::reports_origin(m) {
            1
        } else {
            consumed
        };
        let prefix = &target[..consumed];
        let start = if literal_infix && score == 1 {
            infix::one_edit_start(query, prefix)
        } else {
            infix::start(query, prefix, additional_equalities, score, &mut blocks)?
        };
        start..consumed
    } else {
        0..consumed
    };
    Ok(Some(Location {
        score,
        target: span,
    }))
}

/// A positive number of consecutive operations of the same kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Run {
    /// Operation repeated by this run.
    pub op: EditOperation,
    /// Number of unit operations.
    pub len: usize,
}

/// One optimal alignment of the entire query, with no free flanks in its path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunAlignment {
    /// Exact unit-cost Levenshtein distance: the sum of the non-match run lengths.
    pub score: usize,
    /// Half-open byte range in the original target.
    pub target: Range<usize>,
    /// Positive-length, coalesced operations in forward order, including matches.
    pub runs: Vec<Run>,
}

impl RunAlignment {
    /// Formats the aligned runs directly, without expanding them into unit operations.
    pub fn cigar(&self, format: CigarFormat) -> Cigar<'_> {
        Cigar::from_runs(&self.runs, format)
    }
}

/// Owns all result buffers. Accessors borrow without copying; `Send + Sync`.
#[derive(Clone, Debug)]
pub struct Alignment {
    distance: Option<usize>,
    ends: Vec<isize>,
    starts: Option<Vec<usize>>,
    path: Option<Vec<EditOperation>>,
}
impl Alignment {
    /// `None` means no alignment satisfied the configured bound.
    pub fn edit_distance(&self) -> Option<usize> {
        self.distance
    }
    /// Inclusive target ends, ordered increasingly; `-1` is boundary zero.
    pub fn end_locations(&self) -> &[isize] {
        &self.ends
    }
    /// Starts corresponding to the ends, or `None` when not computed.
    pub fn start_locations(&self) -> Option<&[usize]> {
        self.starts.as_deref()
    }
    /// Exclusive target end at a zero-based report index, or `None` if out of range.
    /// This is a constant-time lookup, including for an empty span at offset zero.
    pub fn end_offset(&self, index: usize) -> Option<usize> {
        self.ends.get(index).copied().map(end_offset)
    }
    /// Exclusive target end offsets, including zero for inclusive end `-1`.
    pub fn end_offsets(&self) -> impl ExactSizeIterator<Item = usize> + '_ {
        self.ends.iter().copied().map(end_offset)
    }
    /// Half-open spans. The path covers only the first span.
    pub fn locations(&self) -> Option<impl ExactSizeIterator<Item = Range<usize>> + '_> {
        Some(
            self.starts
                .as_ref()?
                .iter()
                .zip(self.end_offsets())
                .map(|(&start, end)| start..end),
        )
    }
    /// First-span path. A computed empty path is `Some(&[])`.
    pub fn path(&self) -> Option<&[EditOperation]> {
        self.path.as_deref()
    }
    /// Borrowed, allocation-free CIGAR formatter, absent if no path was computed.
    pub fn cigar(&self, format: CigarFormat) -> Option<Cigar<'_>> {
        self.path().map(|path| Cigar {
            path: CigarPath::Units(path),
            format,
        })
    }
}

/// Unit-cost edit operations. With query=read and target=reference, I/D follow SAM.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditOperation {
    /// Consume equal query and target bytes, cost zero.
    Match = 0,
    /// Consume a query byte only (insertion into target), cost one.
    Insert = 1,
    /// Consume a target byte only (deletion from target), cost one.
    Delete = 2,
    /// Consume unequal query and target bytes, cost one.
    Mismatch = 3,
}
/// How to format matches and mismatches.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CigarFormat {
    /// Merge adjacent matches and mismatches into `M` runs.
    Standard,
    /// Use `=` for matches and `X` for mismatches.
    Extended,
}
/// Formats directly into the caller's formatter, without an intermediate buffer.
#[derive(Clone, Copy, Debug)]
pub struct Cigar<'a> {
    path: CigarPath<'a>,
    format: CigarFormat,
}

#[derive(Clone, Copy, Debug)]
enum CigarPath<'a> {
    Units(&'a [EditOperation]),
    Runs(&'a [Run]),
}

impl<'a> Cigar<'a> {
    /// Borrows a run path for display. Formatting takes time proportional to the
    /// number of runs, not their total length. An empty path formats as `""`.
    pub fn from_runs(runs: &'a [Run], format: CigarFormat) -> Self {
        Self {
            path: CigarPath::Runs(runs),
            format,
        }
    }
}

impl fmt::Display for Cigar<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fn write_runs(
            f: &mut fmt::Formatter<'_>,
            format: CigarFormat,
            runs: impl Iterator<Item = Run>,
        ) -> fmt::Result {
            let mut codes = runs.map(|Run { op, len }| {
                let code = match (op, format) {
                    (EditOperation::Insert, _) => 'I',
                    (EditOperation::Delete, _) => 'D',
                    (EditOperation::Match, CigarFormat::Extended) => '=',
                    (EditOperation::Mismatch, CigarFormat::Extended) => 'X',
                    _ => 'M',
                };
                (code, len)
            });
            let Some((mut previous, len)) = codes.next() else {
                return Ok(());
            };
            // A caller-provided run slice can merge lengths beyond a single usize.
            let mut count = len as u128;
            for (code, len) in codes {
                if code == previous {
                    count += len as u128;
                } else {
                    write!(f, "{count}{previous}")?;
                    previous = code;
                    count = len as u128;
                }
            }
            write!(f, "{count}{previous}")
        }
        match self.path {
            CigarPath::Units(path) => {
                write_runs(f, self.format, path.iter().map(|&op| Run { op, len: 1 }))
            }
            CigarPath::Runs(runs) => write_runs(f, self.format, runs.iter().copied()),
        }
    }
}
