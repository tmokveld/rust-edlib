use super::{Alignment, EditOperation, Run, RunAlignment};
use std::num::NonZeroUsize;

/// Operation counts for one alignment path, excluding unaligned target flanks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AlignmentStats {
    /// Equal byte pairs, including matches under additional equalities.
    pub matches: usize,
    /// Unequal byte pairs.
    pub mismatches: usize,
    /// Query bytes aligned to gaps in the target.
    pub insertions: usize,
    /// Target bytes aligned to gaps in the query.
    pub deletions: usize,
    /// Maximal runs of consecutive insertions.
    pub insertion_runs: usize,
    /// Maximal runs of consecutive deletions.
    pub deletion_runs: usize,
}

impl RunAlignment {
    /// Counts operations in one pass over the runs, without allocating or expanding them.
    pub fn stats(&self) -> AlignmentStats {
        AlignmentStats::count(self.runs.iter().copied())
    }
}

impl Alignment {
    /// Counts operations on the first reported path without allocating.
    /// Returns `None` when no path was computed, and zero counts for an empty path.
    pub fn stats(&self) -> Option<AlignmentStats> {
        let units = self.path()?.iter().map(|&op| Run { op, len: 1 });
        Some(AlignmentStats::count(units))
    }
}

impl AlignmentStats {
    fn count(runs: impl Iterator<Item = Run>) -> Self {
        let mut stats = Self::default();
        let mut previous = None;
        for Run { op, len } in runs {
            match op {
                EditOperation::Match => stats.matches += len,
                EditOperation::Mismatch => stats.mismatches += len,
                EditOperation::Insert => {
                    stats.insertions += len;
                    stats.insertion_runs += usize::from(previous != Some(op));
                }
                EditOperation::Delete => {
                    stats.deletions += len;
                    stats.deletion_runs += usize::from(previous != Some(op));
                }
            }
            previous = Some(op);
        }
        stats
    }

    /// Unit-cost edit distance along the path.
    pub fn edits(&self) -> usize {
        self.mismatches + self.insertions + self.deletions
    }

    /// Number of alignment columns, including gaps.
    pub fn aligned_columns(&self) -> usize {
        self.matches + self.edits()
    }

    /// Number of insertion and deletion runs combined.
    pub fn gap_opens(&self) -> usize {
        self.insertion_runs + self.deletion_runs
    }

    /// Fraction of all columns that match, or `None` for an empty path.
    pub fn identity(&self) -> Option<f64> {
        ratio(self.matches, self.aligned_columns())
    }

    /// The entire query is aligned: `Some(1.0)` unless the query is empty, then `None`.
    pub fn query_coverage(&self) -> Option<f64> {
        (self.matches + self.mismatches + self.insertions != 0).then_some(1.0)
    }

    /// Fraction of the target covered by the path, or `None` for an empty target.
    /// Pass the full original target length, including any unaligned flanks.
    pub fn target_coverage(&self, target_len: usize) -> Option<f64> {
        ratio(self.matches + self.mismatches + self.deletions, target_len)
    }
}

fn ratio(numerator: usize, denominator: usize) -> Option<f64> {
    // Keep division behind a nonzero argument: LLVM can otherwise speculate
    // 0.0 / 0.0 across the branch and raise FE_INVALID in a C caller.
    #[inline(never)]
    fn divide(numerator: usize, denominator: NonZeroUsize) -> f64 {
        numerator as f64 / denominator.get() as f64
    }
    NonZeroUsize::new(denominator).map(|total| divide(numerator, total))
}
